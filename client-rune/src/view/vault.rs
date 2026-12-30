//! Personal, shared team, and Bot vaults share metadata and secure detail handling.
use crate::model::JsonExt;
use crate::vault_templates::{self, MAX_EXTRA_FIELDS, Template};
use rune::{El, Icon, TextEdit, col, row, text};
use rune_kit::{ButtonVariant, ControlSize, Kit, TextInput};
use serde_json::{Value, json};
use std::collections::BTreeMap;

use crate::model::{Action, State, TeamChange, segment};
use crate::theme::{self, FocusHalo as _, font, tr};
use crate::view::{
    icons, muted, panels,
    panels::{field_with, small_primary, value},
    reading, stage, tabs,
};

fn set_text(s: &mut State, key: &str, text: &str) {
    s.edits.insert(key.into(), TextEdit::new(text));
}

fn clear_edits(s: &mut State, keys: &[&str], prefixes: &[&str]) {
    s.edits.retain(|key, _| {
        !keys.contains(&key.as_str()) && !prefixes.iter().any(|prefix| key.starts_with(prefix))
    });
}

fn value_list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

pub const PAGE: &str = "vault";
pub const PATH: &str = "/team/vault";
const SAVED: &str = "/team/vault-saved";
pub const SHARED_PATH: &str = "/team/company-vault";
const SHARED_ITEMS: &str = "/team/company-vault/items";
const SHARED_SAVED: &str = "/team/vault-shared-saved";
const SSH_TEST_RESULT: &str = "/team/vault-ssh-tested";
const SSH_GENERATED: &str = "/team/vault-ssh-generated";
pub(crate) const PERSONAL_PAGE: &str = "personal-vault";
pub(crate) const PERSONAL_PATH: &str = "/vault";
const PERSONAL_SAVED: &str = "/vault-saved";
const BOT: &str = "company-vault-bot";
const SCOPE: &str = "vault-scope";
const SHARED_EDIT: &str = "vault-shared-edit";
const FILTER: &str = "vault-category";
const SEARCH: &str = "vault-search";
const ADD_MENU: &str = "vault-new-menu";
const EDIT: &str = "company-vault-edit";
const EDIT_SCOPE: &str = "vault-edit-scope";
const KIND: &str = "vault-draft-kind";
const EXISTING: &str = "vault-draft-existing";
const LEGACY: &str = "vault-draft-legacy";
const NAME: &str = "company-vault-name";
const SECRET: &str = "company-vault-value";
const DELETE: &str = "company-vault-delete";
const PRIVATE_FIELD: &str = "vault-private-";
const LOADED_FIELD: &str = "vault-loaded-";
const LOADED_DONE: &str = "vault-loaded-done";
const PREFILL_TICKET: &str = "vault-prefill-ticket";
const VIEW_FIELD: &str = "vault-read-";
const VIEW_TICKET: &str = "vault-detail-ticket";
const VIEWED: &str = "vault-detail-open";
const SSH_ACTIVE: &str = "vault-ssh-active";
const SSH_ORIGINAL: &str = "vault-ssh-original";
const SSH_PENDING: &str = "vault-ssh-test-pending";
const SSH_GENERATE: &str = "vault-ssh-generate";
const SSH_GENERATE_PENDING: &str = "vault-ssh-generate-pending";
const SSH_PUBLIC_KEY: &str = "vault-ssh-public-key";
const SSH_ROW: &str = "vault-ssh-row-";
const SSH_FIELDS: [(&str, &str, &str); 4] = [
    ("host", "服务器地址", ""),
    ("port", "端口", "22"),
    ("user", "SSH 登录账号", ""),
    ("host_key", "主机公钥", ""),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Key,
    Ssh,
    Credential(Template),
    Login,
    Card,
    Contact,
}

impl Kind {
    const BASIC: [Self; 4] = [Self::Key, Self::Login, Self::Card, Self::Contact];

    fn all() -> impl Iterator<Item = Self> {
        Self::BASIC
            .into_iter()
            .chain([Self::Ssh])
            .chain(Template::ALL.into_iter().map(Self::Credential))
    }

    fn for_item(item: &Value) -> Option<Self> {
        match item["kind"].as_str()? {
            "key" if item["ssh"].is_array() => Some(Self::Ssh),
            "key" if let Some(id) = item["template"].as_str() => {
                Template::read(id).map(Self::Credential)
            }
            id => Self::BASIC.into_iter().find(|kind| kind.id() == id),
        }
    }

    fn is_key(self) -> bool {
        matches!(self, Self::Key | Self::Ssh | Self::Credential(_))
    }

    fn wire_kind(self) -> &'static str {
        if self.is_key() { "key" } else { self.id() }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Key => "key",
            Self::Ssh => "ssh",
            Self::Credential(t) => t.id(),
            Self::Login => "login",
            Self::Card => "card",
            Self::Contact => "contact",
        }
    }

    fn read(id: &str) -> Option<Self> {
        Self::all().find(|kind| kind.id() == id)
    }

    fn label(self) -> &'static str {
        match self {
            Self::Key => "密钥",
            Self::Ssh => "SSH 密钥",
            Self::Credential(t) => match t {
                Template::Imap => "邮箱（IMAP）",
                Template::Pop3 => "邮箱（POP3）",
                Template::Smtp => "发信（SMTP）",
                Template::Api => "API Key",
                Template::Token => "访问令牌",
                Template::OAuth => "OAuth 客户端",
                Template::Cloud => "云访问密钥",
                Template::Database => "数据库",
                Template::Apple => "App Store Connect",
                Template::Service => "服务账号令牌",
                Template::Custom => "自定义",
            },
            Self::Login => "登录信息",
            Self::Card => "银行卡",
            Self::Contact => "联系信息",
        }
    }

    fn glyph(self) -> &'static Icon {
        match self {
            Self::Key => &icons::VAULT_KEY,
            Self::Ssh => &icons::TERMINAL,
            Self::Credential(t) => match t {
                Template::Imap => &panels::icons::MAIL,
                Template::Pop3 => &icons::INBOX,
                Template::Smtp => &icons::SEND,
                Template::Api => &icons::CODE,
                Template::Token => &icons::VAULT_TOKEN,
                Template::OAuth => &panels::icons::SHIELD_CHECK,
                Template::Cloud => &icons::VAULT_CLOUD,
                Template::Database => &panels::icons::SERVER,
                Template::Apple => &icons::STORE,
                Template::Service => &panels::icons::BOT,
                Template::Custom => &icons::SLIDERS_HORIZONTAL,
            },
            Self::Login => &icons::HYPERLINK,
            Self::Card => &icons::CARD,
            Self::Contact => &icons::USER,
        }
    }

    fn sensitive(self, key: &str) -> bool {
        match self {
            Self::Credential(t) => t.sensitive(key),
            Self::Key | Self::Ssh | Self::Login | Self::Card => key == "value",
            Self::Contact => false,
        }
    }

    fn private_fields(self) -> impl Iterator<Item = (&'static str, &'static str)> {
        let fields: &'static [(&str, &str)] = match self {
            Self::Key => &[("value", "密钥")],
            Self::Ssh => &[("value", "私钥")],
            Self::Credential(t) => t.fields(),
            Self::Login => &[
                ("username", "用户名"),
                ("website", "网站"),
                ("value", "密码"),
            ],
            Self::Card => &[
                ("holder", "持卡人"),
                ("expiry", "有效期"),
                ("value", "卡号"),
            ],
            Self::Contact => &[("email", "邮箱"), ("phone", "电话")],
        };
        fields.iter().copied()
    }
}

struct Item<'a> {
    id: &'a str,
    kind: Kind,
    title: &'a str,
    subtitle: Option<&'a str>,
    legacy: bool,
    ssh: Option<&'a Value>,
    public_key: Option<&'a str>,
}

impl<'a> Item<'a> {
    fn read(item: &'a Value) -> Option<Self> {
        Some(Self {
            id: item["id"].as_str()?,
            kind: Kind::for_item(item)?,
            title: item["title"].as_str()?,
            subtitle: item.str_nonempty("subtitle"),
            legacy: false,
            ssh: item.get("ssh").filter(|ssh| ssh.is_array()),
            public_key: item["public_key"]
                .as_str()
                .filter(|key| key.starts_with("ssh-ed25519 ")),
        })
    }
}

fn items(answer: &Value) -> Vec<Item<'_>> {
    let array = |key| answer[key].as_list().iter();
    array("items")
        .filter_map(Item::read)
        .chain(array("secrets").filter_map(|item| {
            let name = item["name"].as_str()?;
            Some(Item {
                id: name,
                kind: Kind::Key,
                title: name,
                subtitle: None,
                legacy: true,
                ssh: None,
                public_key: None,
            })
        }))
        .collect()
}

pub fn team_vault_available(s: &State) -> bool {
    s.team().is_some_and(|team| team["guest"] != true)
}

/// An admin in their own workbench, who alone can create a team Bot and store its keys.
pub(crate) fn team_admin_here(s: &State) -> bool {
    team_vault_available(s) && s.hooks.session().is_team_admin(s)
}

fn team_shown(s: &State) -> bool {
    team_vault_available(s) && stage::shows(s, stage::COMPANY) && s.stage.page == PAGE
}

pub(crate) fn personal_available(s: &State) -> bool {
    s.team().is_none_or(|team| team["guest"] != true)
}

fn personal_shown(s: &State) -> bool {
    personal_available(s) && s.panel.as_deref() == Some(PERSONAL_PAGE)
}

fn bot_scope_selected(s: &State) -> bool {
    s.edits.get(SCOPE).is_some_and(|scope| scope.text == "bots")
}

fn selected_bot<'a>(s: &'a State, answer: &'a Value) -> Option<&'a Value> {
    let bots = answer["bots"].as_array()?;
    if let Some(selected) = s.edits.get(BOT) {
        bots.iter().find(|bot| bot["id"] == selected.text)
    } else {
        bots.first()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VaultScope<Id> {
    Personal,
    Shared,
    Bot(Id),
    PersonalBot(Id),
}

type Scope<'a> = VaultScope<&'a str>;

impl<'a> Scope<'a> {
    fn bot(self) -> Option<&'a str> {
        match self {
            Self::Bot(bot) | Self::PersonalBot(bot) => Some(bot),
            Self::Personal | Self::Shared => None,
        }
    }

    fn current(s: &'a State) -> Option<Self> {
        if team_shown(s) {
            if s.hooks.session().is_team_admin(s) && bot_scope_selected(s) {
                let bot = selected_bot(s, s.panel_cache.get(PATH)?)?;
                Some(Self::Bot(bot["id"].as_str()?))
            } else {
                s.panel_cache.get(SHARED_PATH)?;
                Some(Self::Shared)
            }
        } else if personal_shown(s) {
            if bot_scope_selected(s) {
                let bot = selected_bot(s, s.panel_cache.get(PERSONAL_PATH)?)?;
                Some(Self::PersonalBot(bot["id"].as_str()?))
            } else {
                Some(Self::Personal)
            }
        } else {
            None
        }
    }

    fn may_view(self, s: &State) -> bool {
        s.ready && !s.busy && Scope::current(s) == Some(self)
    }

    fn can_manage(self, s: &State) -> bool {
        self != Self::Shared || s.hooks.session().is_team_admin(s)
    }

    fn may_manage(self, s: &State) -> bool {
        self.may_view(s) && self.can_manage(s)
    }

    fn owned(self) -> VaultScope<String> {
        match self {
            Self::Personal => VaultScope::Personal,
            Self::Shared => VaultScope::Shared,
            Self::Bot(bot) => VaultScope::Bot(bot.to_owned()),
            Self::PersonalBot(bot) => VaultScope::PersonalBot(bot.to_owned()),
        }
    }

    fn bind(self, s: &mut State) {
        if let Some(bot) = self.bot() {
            set_text(s, BOT, bot);
        }
    }

    fn collection(self) -> std::borrow::Cow<'static, str> {
        match self {
            Self::Personal => PERSONAL_PATH.into(),
            Self::Shared => SHARED_ITEMS.into(),
            Self::Bot(bot) => format!("{PATH}/{}/items", segment(bot)).into(),
            Self::PersonalBot(bot) => format!("{PERSONAL_PATH}/bots/{}/items", segment(bot)).into(),
        }
    }
}

impl VaultScope<String> {
    fn borrowed(&self) -> Scope<'_> {
        match self {
            Self::Personal => Scope::Personal,
            Self::Shared => Scope::Shared,
            Self::Bot(bot) => Scope::Bot(bot),
            Self::PersonalBot(bot) => Scope::PersonalBot(bot),
        }
    }
}

fn team_list_path(s: &State) -> &'static str {
    if s.hooks.session().is_team_admin(s) && bot_scope_selected(s) {
        PATH
    } else {
        SHARED_PATH
    }
}

pub fn read(s: &mut State) {
    if team_vault_available(s) {
        s.dispatch(Action::ReadPanel(team_list_path(s).into()));
    }
}

pub(crate) fn replies(path: &str) -> bool {
    matches!(
        path,
        PATH | SAVED
            | SSH_TEST_RESULT
            | SSH_GENERATED
            | SHARED_PATH
            | SHARED_SAVED
            | PERSONAL_PATH
            | PERSONAL_SAVED
    )
}

pub(crate) fn answered(s: &mut State, path: &str, result: Result<Value, String>) -> bool {
    let (shown, list) = match path {
        PATH | SAVED | SSH_TEST_RESULT | SSH_GENERATED => {
            (team_shown(s) && s.hooks.session().is_team_admin(s), PATH)
        }
        SHARED_PATH => (team_shown(s), SHARED_PATH),
        SHARED_SAVED => (
            team_shown(s) && s.hooks.session().is_team_admin(s),
            SHARED_PATH,
        ),
        PERSONAL_PATH | PERSONAL_SAVED => (personal_shown(s), PERSONAL_PATH),
        _ => return false,
    };
    if !shown {
        return false;
    }
    let active = list == PERSONAL_PATH || list == team_list_path(s);
    if path == SSH_GENERATED {
        if !active {
            return false;
        }
        let Some((bot, id)) = s
            .edits
            .remove(SSH_GENERATE_PENDING)
            .and_then(|edit| serde_json::from_str::<(String, String)>(&edit.text).ok())
        else {
            return false;
        };
        if !s.edits.get(BOT).is_some_and(|entry| entry.text == bot)
            || !s.edits.get(EDIT).is_some_and(|entry| entry.text == id)
        {
            return false;
        }
        match result {
            Ok(reply) => {
                let Some(item) = Item::read(&reply["item"]).filter(|item| {
                    item.id == id
                        && item.kind == Kind::Ssh
                        && item.ssh.is_some()
                        && item.public_key.is_some()
                }) else {
                    s.error = Some(tr("无法读取项目"));
                    return true;
                };
                start_form(s, Scope::Bot(&bot), item, true);
                add_ssh_target(s);
                s.dispatch(Action::ReadPanel(list.into()));
            }
            Err(error) => s.error = Some(error),
        }
        return true;
    }
    if path == SSH_TEST_RESULT {
        if !active {
            return false;
        }
        let Some((row, tested)) = s
            .edits
            .remove(SSH_PENDING)
            .and_then(|pending| serde_json::from_str::<(usize, Value)>(&pending.text).ok())
        else {
            return false;
        };
        match result {
            Ok(_) => {
                if s.edits.contains_key(&ssh_field(row, "name")) {
                    set_text(s, &ssh_field(row, "tested"), &tested.to_string());
                }
            }
            Err(error) => s.error = Some(error),
        }
        return true;
    }
    match result {
        Ok(reply) if path == list => {
            if list != SHARED_PATH && s.edits.contains_key(BOT) && selected_bot(s, &reply).is_none()
            {
                s.edits.remove(BOT);
                if active && bot_scope_selected(s) {
                    close_form(s);
                }
            }
            s.panel_cache.insert(list.into(), reply);
        }
        Ok(_) if active => {
            close_form(s);
            s.dispatch(Action::ReadPanel(list.into()));
        }
        Ok(_) => {
            s.panel_cache.remove(list);
        }
        Err(error) => {
            if path == list {
                s.panel_cache.remove(list);
                if active {
                    close_form(s);
                }
            }
            if active {
                s.error = Some(error);
            }
        }
    }
    true
}

fn hide_details(s: &mut State) {
    s.edits.remove(VIEW_TICKET);
    s.edits.remove(VIEWED);
    s.edits.retain(|key, _| !key.starts_with(VIEW_FIELD));
}

fn close_form(s: &mut State) {
    hide_details(s);
    clear_edits(
        s,
        &[
            ADD_MENU,
            BOT_MENU,
            FILTER_MENU,
            EDIT,
            EDIT_SCOPE,
            KIND,
            EXISTING,
            LEGACY,
            NAME,
            SECRET,
            DELETE,
            SHARED_EDIT,
            PREFILL_TICKET,
            LOADED_DONE,
        ],
        &[PRIVATE_FIELD, LOADED_FIELD, "vault-ssh-"],
    );
}

pub(crate) fn dismiss_personal_form(s: &mut State) -> bool {
    if !personal_shown(s) {
        return false;
    }
    if s.edits.contains_key(FILTER_MENU)
        || s.edits.contains_key(BOT_MENU)
        || s.edits.contains_key(ADD_MENU)
    {
        close_menu(s);
        return true;
    }
    if s.edits.contains_key(DELETE) {
        s.edits.remove(DELETE);
        return true;
    }
    if s.edits.contains_key(VIEWED) || s.edits.contains_key(VIEW_TICKET) {
        hide_details(s);
        return true;
    }
    if s.edits.contains_key(EDIT) {
        close_form(s);
        return true;
    }
    false
}

fn discard_page(s: &mut State, path: &str) {
    close_form(s);
    for key in [BOT, FILTER, SEARCH, SCOPE] {
        s.edits.remove(key);
    }
    s.panel_cache.remove(path);
}

pub fn discard(s: &mut State) {
    discard_page(s, PATH);
    s.panel_cache.remove(SHARED_PATH);
}

pub fn revoke_bot_scope(s: &mut State) {
    s.panel_cache.remove(PATH);
    if bot_scope_selected(s) {
        s.edits.remove(SCOPE);
        s.edits.remove(BOT);
        s.edits.remove(FILTER);
        s.edits.remove(SEARCH);
        close_form(s);
        if team_shown(s) && !s.panel_cache.contains_key(SHARED_PATH) {
            read(s);
        }
    } else if s
        .edits
        .get(EDIT_SCOPE)
        .is_some_and(|edit| edit.text == SHARED_ITEMS)
        && (s.edits.contains_key(SHARED_EDIT) || !s.edits.contains_key(EXISTING))
    {
        close_form(s);
    }
}

pub(crate) fn discard_personal(s: &mut State) {
    discard_page(s, PERSONAL_PATH);
}

fn start_form(s: &mut State, scope: Scope<'_>, item: Item<'_>, existing: bool) {
    close_form(s);
    s.error = None;
    set_text(s, EDIT, item.id);
    set_text(s, EDIT_SCOPE, &scope.collection());
    set_text(s, KIND, item.kind.id());
    set_text(s, NAME, item.title);
    if existing {
        set_text(s, EXISTING, "1");
    }
    if item.legacy {
        set_text(s, LEGACY, "1");
    }
    if let Some(key) = item.public_key {
        set_text(s, SSH_PUBLIC_KEY, key);
    } else if let Kind::Credential(t) = item.kind {
        if !existing && t == Template::Custom {
            add_extra(s);
        }
        for &(key, _) in t.fields() {
            let initial = if existing { "" } else { t.default_value(key) };
            let mut edit = TextEdit::new(initial);
            edit.set_secure(t.sensitive(key));
            s.edits.insert(input_key(key), edit);
        }
    } else if item.kind != Kind::Contact {
        s.edits.insert(SECRET.into(), TextEdit::new("").secure());
    }
    if let Some(ssh) = item.ssh {
        for (row, entry) in ssh.as_list().iter().enumerate() {
            set_text(
                s,
                &ssh_field(row, "name"),
                entry["name"].as_str().unwrap_or_default(),
            );
            set_text(
                s,
                &ssh_field(row, "shell"),
                if entry["target"]["shell"] == true {
                    "true"
                } else {
                    "false"
                },
            );
            if entry["target"]["production"] == true {
                set_text(s, &ssh_field(row, "production"), "true");
            }
            for (property, _, _) in SSH_FIELDS {
                let saved = &entry["target"][property];
                let key = ssh_field(row, property);
                if let Some(text) = saved.as_str() {
                    set_text(s, &key, text);
                } else if let Some(port) = saved.as_u64() {
                    set_text(s, &key, &port.to_string());
                }
            }
        }
        set_text(s, SSH_ORIGINAL, &ssh.to_string());
    }
}

fn random_id() -> Option<String> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).ok()?;
    Some(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn new_item(s: &mut State, scope: Scope<'_>, kind: Kind) {
    let Some(id) = random_id() else {
        close_form(s);
        s.error = Some(tr("无法创建新项目"));
        return;
    };
    s.edits.remove(SEARCH);
    if s.edits
        .get(FILTER)
        .is_some_and(|edit| Kind::read(&edit.text).is_some())
    {
        set_text(s, FILTER, kind.id());
    }
    start_form(
        s,
        scope,
        Item {
            id: &id,
            kind,
            title: "",
            subtitle: None,
            legacy: false,
            ssh: None,
            public_key: None,
        },
        false,
    );
}

fn new_ssh_item(s: &mut State, scope: Scope<'_>) {
    if !matches!(scope, Scope::Bot(_)) || !crate::capabilities::team_ssh_deployment(s) {
        return;
    }
    new_item(s, scope, Kind::Ssh);
    if s.edits.contains_key(EDIT) {
        set_text(s, SSH_GENERATE, "1");
        s.edits.remove(SECRET);
    }
}

fn begin_item(s: &mut State, scope: Scope<'_>, kind: Kind) {
    if !scope.may_manage(s) {
        return;
    }
    scope.bind(s);
    new_item(s, scope, kind);
    if kind == Kind::Ssh && s.edits.contains_key(EDIT) {
        add_ssh_target(s);
    }
}

fn open_item(s: &mut State, scope: Scope<'_>, item: Item<'_>) {
    if !scope.may_view(s) {
        return;
    }
    scope.bind(s);
    start_form(s, scope, item, true);
    if let Some(draft) = Draft::read(s, scope) {
        if scope == Scope::Shared {
            request_details(s, scope, &draft);
        } else if matches!(draft.kind, Kind::Credential(_)) {
            request_prefill(s, scope, &draft);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Destination {
    Personal,
    Team,
}

pub(crate) fn chat_destination(s: &State, bot: &str) -> Option<Destination> {
    let entry = s
        .bots
        .iter()
        .find(|entry| entry["id"] == bot && entry["provider"] != "room")?;
    if entry["team"].is_object() {
        team_admin_here(s).then_some(Destination::Team)
    } else {
        personal_available(s).then_some(Destination::Personal)
    }
}

pub(crate) fn chat_available(s: &State, bot: &str) -> bool {
    s.ready && !s.busy && chat_destination(s, bot).is_some()
}

pub(crate) fn open_chat_form(s: &mut State, bot: &str, kind: Option<Kind>) {
    if !s.ready || s.busy {
        return;
    }
    let scope = match chat_destination(s, bot) {
        Some(Destination::Team) => {
            s.with_hooks(|h, s| h.navigation().company_stage().map(|c| c.open_page(s, PAGE)));
            set_text(s, SCOPE, "bots");
            set_text(s, BOT, bot);
            read(s);
            Scope::Bot(bot)
        }
        Some(Destination::Personal) => {
            panels::open_personal_vault(s);
            if kind.is_none_or(|kind| kind.is_key() && kind != Kind::Credential(Template::Apple)) {
                set_text(s, SCOPE, "bots");
                set_text(s, BOT, bot);
                Scope::PersonalBot(bot)
            } else {
                s.edits.remove(SCOPE);
                s.edits.remove(BOT);
                Scope::Personal
            }
        }
        None => return,
    };
    if let Some(kind) = kind {
        new_item(s, scope, kind);
    } else {
        close_form(s);
        set_text(s, ADD_MENU, "1");
    }
}

pub(crate) fn open_ssh_form(s: &mut State, bot: &str) {
    if s.ready && !s.busy && chat_destination(s, bot) == Some(Destination::Team) {
        open_chat_form(s, bot, None);
        new_ssh_item(s, Scope::Bot(bot));
    }
}

pub(crate) fn seed_chat_value(s: &mut State, value: String) {
    if (personal_shown(s) || team_shown(s))
        && let Some(edit) = s.edits.get_mut(SECRET)
    {
        *edit = TextEdit::new(value).secure();
    }
}

#[derive(Clone)]
struct Draft {
    // A legacy Team key keeps its name as the route component.
    id: String,
    kind: Kind,
    existing: bool,
    legacy: bool,
}

impl Draft {
    fn read(s: &State, scope: Scope<'_>) -> Option<Self> {
        if s.edits.get(EDIT_SCOPE)?.text != scope.collection() {
            return None;
        }
        Some(Self {
            id: s.edits.get(EDIT)?.text.clone(),
            kind: Kind::read(&s.edits.get(KIND)?.text)?,
            existing: s.edits.contains_key(EXISTING),
            legacy: s.edits.contains_key(LEGACY),
        })
    }

    fn request(&self, scope: Scope<'_>) -> (String, &'static str) {
        let id = segment(&self.id);
        if let Scope::Bot(bot) = scope
            && self.legacy
        {
            return (format!("{PATH}/{}/{id}", segment(bot)), SAVED);
        }
        let reply = match scope {
            Scope::Bot(_) => SAVED,
            Scope::Shared => SHARED_SAVED,
            Scope::Personal | Scope::PersonalBot(_) => PERSONAL_SAVED,
        };
        (format!("{}/{id}", scope.collection()), reply)
    }

    fn is_open(&self, s: &State, scope: Scope<'_>) -> bool {
        s.edits
            .get(EDIT_SCOPE)
            .is_some_and(|edit| edit.text == scope.collection())
            && s.edits.get(EDIT).is_some_and(|edit| edit.text == self.id)
    }

    fn needs_fields(&self, s: &State) -> bool {
        self.existing
            && !self.legacy
            && matches!(self.kind, Kind::Credential(_))
            && !s.edits.contains_key(LOADED_DONE)
    }

    fn template(&self, s: &State) -> Option<Template> {
        match self.kind {
            Kind::Credential(t) => Some(t),
            Kind::Key if !self.legacy && extra_rows(s).next().is_some() => Some(Template::Custom),
            _ => None,
        }
    }

    fn credential_editable(&self, s: &State, scope: Scope<'_>) -> bool {
        self.ssh_available(s, scope)
            || !matches!(scope, Scope::Bot(_))
            || saved_ssh_targets(s).is_empty()
    }

    fn ssh_available(&self, s: &State, scope: Scope<'_>) -> bool {
        crate::capabilities::team_ssh_deployment(s)
            && matches!(scope, Scope::Bot(_))
            && matches!(self.kind, Kind::Key | Kind::Ssh)
            && self.template(s).is_none()
    }
}

fn request_prefill(s: &mut State, scope: Scope<'_>, draft: &Draft) {
    if !scope.may_view(s) || !draft.is_open(s, scope) || !draft.existing || draft.legacy {
        return;
    }
    let Some(ticket) = random_id() else {
        return;
    };
    set_text(s, PREFILL_TICKET, &ticket);
    s.dispatch(Action::ReadVaultItem {
        path: draft.request(scope).0,
        ticket,
    });
}

fn request_details(s: &mut State, scope: Scope<'_>, draft: &Draft) {
    if !scope.may_view(s) || !draft.is_open(s, scope) || !draft.existing || draft.legacy {
        return;
    }
    let Some(ticket) = random_id() else {
        s.error = Some(tr("无法读取项目"));
        return;
    };
    s.edits.remove(PREFILL_TICKET);
    hide_details(s);
    set_text(s, VIEW_TICKET, &ticket);
    s.error = None;
    s.dispatch(Action::ReadVaultItem {
        path: draft.request(scope).0,
        ticket,
    });
}

pub(crate) fn detail_answered(
    s: &mut State,
    path: &str,
    ticket: &str,
    result: Result<Value, String>,
) -> bool {
    let Some(scope) = Scope::current(s) else {
        return false;
    };
    let Some(draft) = Draft::read(s, scope) else {
        return false;
    };
    let is_view = s
        .edits
        .get(VIEW_TICKET)
        .is_some_and(|current| current.text == ticket);
    let is_prefill = s
        .edits
        .get(PREFILL_TICKET)
        .is_some_and(|current| current.text == ticket);
    if draft.legacy
        || s.edits.contains_key(SSH_ORIGINAL)
        || !draft.existing
        || draft.request(scope).0 != path
        || (!is_view && !is_prefill)
    {
        return false;
    }
    // A later reveal reads the stored values without resetting unsaved edits.
    let prefill = !s.edits.contains_key(LOADED_DONE) && scope.can_manage(s);
    s.edits.remove(PREFILL_TICKET);
    if is_view {
        hide_details(s);
    }
    match result {
        Ok(mut response) => {
            let Some(item) = response
                .get_mut("item")
                .filter(|item| item["id"] == draft.id && Kind::for_item(item) == Some(draft.kind))
            else {
                if is_view {
                    s.error = Some(tr("无法读取项目"));
                }
                return true;
            };
            let item = if matches!(draft.kind, Kind::Credential(_)) {
                let Some(fields) = item.get_mut("fields").filter(|v| {
                    v.as_object().is_some_and(|fields| {
                        !fields.is_empty() && fields.values().all(Value::is_string)
                    })
                }) else {
                    if is_view {
                        s.error = Some(tr("无法读取项目"));
                    }
                    return true;
                };
                fields
            } else {
                item
            };
            if let Kind::Credential(t) = draft.kind {
                if t != Template::Apple {
                    for (i, (name, value)) in item
                        .as_object()
                        .unwrap()
                        .iter()
                        .filter(|(key, _)| {
                            !t.fields().iter().any(|(field, _)| key.as_str() == *field)
                        })
                        .take(MAX_EXTRA_FIELDS)
                        .enumerate()
                    {
                        let Some(value) = value.as_str() else {
                            continue;
                        };
                        if prefill {
                            set_extra(s, i, name, "");
                            set_text(s, &extra_key(i, "saved-name"), name);
                            s.edits
                                .insert(extra_key(i, "saved-value"), TextEdit::new(value).secure());
                        }
                        if is_view {
                            set_text(s, &format!("{VIEW_FIELD}extra-{i}-name"), name);
                            s.edits.insert(
                                format!("{VIEW_FIELD}extra-{i}"),
                                TextEdit::new(value).secure(),
                            );
                        }
                    }
                }
                s.edits.retain(|key, _| !key.starts_with(LOADED_FIELD));
                set_text(s, LOADED_DONE, "1");
                for &(key, _) in t.fields() {
                    if !t.sensitive(key)
                        && let Some(val) = item[key].as_str().filter(|v| !v.is_empty())
                    {
                        set_text(s, &loaded_key(key), val);
                        let input = input_key(key);
                        if !s.edits.contains_key(&removal_key(key))
                            && s.edits.get(&input).is_none_or(|edit| edit.text.is_empty())
                        {
                            set_text(s, &input, val);
                        }
                    }
                }
            }
            if is_view {
                for (key, _) in draft.kind.private_fields() {
                    if let Value::String(value) = item[key].take() {
                        s.edits
                            .insert(format!("{VIEW_FIELD}{key}"), TextEdit::new(value).secure());
                    }
                }
                set_text(s, VIEWED, "1");
            }
        }
        Err(error) => {
            if is_view {
                s.error = Some(error);
            }
        }
    }
    true
}

fn input_key(key: &str) -> String {
    if key == "value" {
        SECRET.into()
    } else {
        format!("{PRIVATE_FIELD}{key}")
    }
}

fn removal_key(key: &str) -> String {
    format!("{PRIVATE_FIELD}remove-{key}")
}

fn loaded_key(key: &str) -> String {
    format!("{LOADED_FIELD}{key}")
}

fn entered<'a>(s: &'a State, key: &str) -> Option<&'a str> {
    s.edits
        .get(&input_key(key))
        .map(|edit| edit.text.as_str())
        .filter(|text| !text.trim().is_empty())
}

fn valid_team_key(name: &str) -> bool {
    let mut letters = name.bytes();
    name.len() <= 64
        && letters
            .next()
            .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && letters.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
}

fn save(s: &mut State, scope: Scope<'_>, draft: &Draft) {
    if !scope.may_manage(s) || !draft.is_open(s, scope) || draft.needs_fields(s) {
        return;
    }
    let title = value(s, NAME, "");
    let title = title.trim();
    if s.edits.contains_key(SSH_GENERATE) {
        let Scope::Bot(bot) = scope else {
            return;
        };
        if !crate::capabilities::team_ssh_deployment(s)
            || draft.kind != Kind::Ssh
            || draft.existing
            || draft.legacy
            || !valid_team_key(title)
            || s.edits.contains_key(SSH_GENERATE_PENDING)
        {
            return;
        }
        let body = json!({"title":title});
        let (path, _) = draft.request(scope);
        set_text(s, SSH_GENERATE_PENDING, &json!([bot, draft.id]).to_string());
        s.error = None;
        s.dispatch(Action::team_page(
            format!("{path}/ssh-generate"),
            TeamChange::Post(body),
            SSH_GENERATED,
        ));
        return;
    }
    let managed = s.edits.contains_key(SSH_PUBLIC_KEY);
    let deployment = if draft.ssh_available(s, scope) {
        let Some(targets) = ssh_targets(s, &ssh_rows(s)) else {
            return;
        };
        if !targets.is_empty()
            && draft.existing
            && !s.edits.contains_key(SSH_ORIGINAL)
            && entered(s, "value").is_none()
        {
            return;
        }
        let saved = saved_ssh_targets(s);
        (saved != targets).then_some((saved, targets))
    } else {
        None
    };
    let credential_editable = draft.credential_editable(s, scope);
    let mut body = if draft.legacy {
        if !credential_editable {
            return;
        }
        match entered(s, "value") {
            Some(secret) => json!({"value":secret}),
            None => return,
        }
    } else {
        json!({"kind":draft.kind.wire_kind(),"title":title})
    };
    if let Some(t) = draft.template(s) {
        if template_error(s, t, draft.existing).is_some() {
            return;
        }
        let Ok(extra) = extra_changes(s, t) else {
            return;
        };
        let removing_out_host = s.edits.contains_key(&removal_key("out_host"))
            || (draft.existing
                && s.edits.contains_key(&loaded_key("out_host"))
                && entered(s, "out_host").is_none());
        body["template"] = json!(t.id());
        body["fields"] = Value::Object(
            t.fields()
                .iter()
                .filter_map(|&(key, _)| {
                    if key == "out_port" && removing_out_host {
                        return None;
                    }
                    if s.edits.contains_key(&removal_key(key)) {
                        return Some((key.to_owned(), json!("")));
                    }
                    let loaded = s.edits.get(&loaded_key(key)).map(|edit| edit.text.as_str());
                    match entered(s, key) {
                        Some(val) => {
                            let normalized = if t.sensitive(key) { val } else { val.trim() };
                            if draft.existing && loaded == Some(normalized) {
                                None
                            } else {
                                Some((key.to_owned(), json!(val)))
                            }
                        }
                        None if draft.existing && t.optional(key) && loaded.is_some() => {
                            Some((key.to_owned(), json!("")))
                        }
                        None => None,
                    }
                })
                .chain(
                    extra
                        .into_iter()
                        .map(|(name, val)| (name.to_owned(), json!(val))),
                )
                .collect(),
        );
    } else if !draft.legacy && credential_editable {
        for (key, _) in draft.kind.private_fields() {
            if !(managed && key == "value")
                && let Some(text) = entered(s, key)
            {
                body[key] = json!(text);
            }
        }
    }
    if let Some((saved, targets)) = deployment {
        body["ssh"] = Value::Array(targets);
        if !draft.legacy {
            body["ssh_before"] = Value::Array(saved);
        }
    }
    hide_details(s);
    s.error = None;
    let (path, reply) = draft.request(scope);
    s.dispatch(Action::team_page(path, TeamChange::Put(body), reply));
}

fn vault_edit<'a>(s: &'a mut State, key: &str, default: &str) -> &'a mut TextEdit {
    s.edits.remove(DELETE);
    s.edits
        .entry(key.to_owned())
        .or_insert_with(|| TextEdit::new(default))
}

fn secure_edit<'a>(s: &'a mut State, key: &str) -> &'a mut TextEdit {
    s.edits.remove(DELETE);
    let edit = s.edit_mut(key);
    edit.set_secure(true);
    edit
}

pub(crate) fn key_input(
    s: &State,
    k: &Kit,
    key: &str,
    label: &str,
    placeholder: &str,
    disabled: bool,
    submit: impl Fn(&mut State, &mut rune::Tx) + 'static,
) -> El {
    let edit = s.edit(key).secure();
    let bind = key.to_owned();
    let paste = bind.clone();
    // Rune uses a fixed mask for multiline secrets. Give ordinary passwords a
    // bullet per character and a movable caret, keeping pasted key blocks opaque.
    let multiline = edit.text.contains(['\r', '\n']);
    let mut field = rune::text_input(&edit, font(k, 13.0, 400.0).lh(18.0))
        .key("input")
        .w_full()
        .label(label)
        .placeholder(placeholder, k.c.text_faint)
        .color(k.c.text_base)
        .caret(k.c.text_base, k.selection())
        .disabled(disabled)
        .on_edit(move |s: &mut State| secure_edit(s, &bind))
        .on_input_paste(move |s: &mut State, content, _| {
            let text = content.text();
            if text.is_empty() {
                return false;
            }
            let edit = secure_edit(s, &paste);
            if multiline {
                let (start, end) = edit.range();
                let len = edit.text.len();
                edit.set_selection(if start == end { len } else { 0 }, len);
            }
            // Rune's default paste normalizes line endings before it inserts the text.
            edit.insert(text);
            true
        })
        .on_submit(submit);
    if !multiline {
        field = field.single_line();
    }
    theme::well_state(
        k,
        col()
            .w_full()
            .px(8.0)
            .py(7.0)
            .child(rune::auto_grow(field, 1, 8)),
        super::field::state(s, key, &edit).disabled(disabled),
    )
    // The well's own 2pt left inset replaces the field's; give its 8pt back.
    .pl(8.0)
    .key(key)
}

fn secret_input(
    s: &State,
    k: &Kit,
    (key, label): (&str, &str),
    secure: bool,
    disabled: bool,
    existing: bool,
    submit: impl Fn(&mut State, &mut rune::Tx) + 'static,
) -> El {
    let key = input_key(key);
    let edit = s.edit(&key);
    let bind = key.clone();
    let label = tr(label);
    let placeholder = if existing {
        tr("留空保留原值")
    } else {
        String::new()
    };
    let input = if secure
        && key == SECRET
        && s.edits
            .get(KIND)
            .is_some_and(|kind| matches!(kind.text.as_str(), "key" | "ssh"))
    {
        key_input(s, k, &key, &label, &placeholder, disabled, submit)
    } else {
        let mut field = TextInput::new(&edit)
            .label(&label)
            .placeholder(&placeholder)
            .width(None)
            .disabled(disabled)
            .on_edit(move |s: &mut State| {
                if secure {
                    secure_edit(s, &bind)
                } else {
                    vault_edit(s, &bind, "")
                }
            })
            .on_submit(submit)
            .plain();
        if secure {
            field = field.secure();
        }
        theme::well_state(k, field.build(k), super::field::state(s, &key, &edit))
    };
    crate::view::field::field(k, label, false, input.key(key))
}

// Index the controls independently of the names, which can change while editing.
fn extra_key(row: usize, part: &str) -> String {
    format!("{PRIVATE_FIELD}extra-{row}-{part}")
}

fn extra_rows(s: &State) -> impl Iterator<Item = usize> + '_ {
    (0..MAX_EXTRA_FIELDS).filter(|&i| s.edits.contains_key(&extra_key(i, "name")))
}

fn scalar_field(s: &State) -> bool {
    s.edits.get(KIND).is_some_and(|kind| kind.text == "key")
        && (s.edits.contains_key(EXISTING) || entered(s, "value").is_some())
}

fn set_extra(s: &mut State, i: usize, name: &str, value: &str) {
    set_text(s, &extra_key(i, "name"), name);
    s.edits
        .insert(extra_key(i, "value"), TextEdit::new(value).secure());
}

fn add_extra(s: &mut State) {
    s.edits.remove(DELETE);
    if extra_rows(s).count() + usize::from(scalar_field(s)) >= MAX_EXTRA_FIELDS {
        return;
    }
    if let Some(i) = (0..MAX_EXTRA_FIELDS).find(|&i| !s.edits.contains_key(&extra_key(i, "name"))) {
        set_extra(s, i, "", "");
    }
}

fn extra_blank(s: &State) -> Option<String> {
    for i in extra_rows(s) {
        let name_key = extra_key(i, "name");
        if s.edits
            .get(&name_key)
            .is_none_or(|edit| edit.text.trim().is_empty())
        {
            return Some(name_key);
        }
        let val_key = extra_key(i, "value");
        let has_saved = s
            .edits
            .get(&extra_key(i, "saved-value"))
            .is_some_and(|edit| !edit.text.trim().is_empty());
        if !has_saved
            && s.edits
                .get(&val_key)
                .is_none_or(|edit| edit.text.trim().is_empty())
        {
            return Some(val_key);
        }
    }
    None
}

/// The added fields as they are saved, or the row of the first that cannot be and why.
fn extra_changes(s: &State, t: Template) -> Result<BTreeMap<&str, &str>, (usize, &'static str)> {
    let mut saved = BTreeMap::new();
    let mut current = BTreeMap::<&str, &str>::new();
    let scalar = scalar_field(s);
    let read = |i, part| {
        s.edits
            .get(&extra_key(i, part))
            .map(|edit| edit.text.as_str())
    };
    for i in 0..MAX_EXTRA_FIELDS {
        let original = read(i, "saved-name");
        if let Some(name) = original {
            saved.insert(name, read(i, "saved-value").unwrap_or_default());
        }
        let Some(name) = read(i, "name") else {
            continue;
        };
        let value = read(i, "value").unwrap_or_default();
        // Existing custom field values start blank; an empty edit preserves the saved secret.
        let value = if value.trim().is_empty()
            && let Some(saved_value) = read(i, "saved-value").filter(|v| !v.is_empty())
        {
            saved_value
        } else {
            value
        };
        if name.is_empty() || value.trim().is_empty() {
            return Err((i, ""));
        }
        if !vault_templates::valid_field_name(name) || value.contains('\0') || t == Template::Apple
        {
            return Err((i, "保险箱项目字段格式无效"));
        }
        if (scalar && name.eq_ignore_ascii_case("value"))
            || t.fields()
                .iter()
                .any(|(key, _)| name.eq_ignore_ascii_case(key))
            || current.keys().any(|key| name.eq_ignore_ascii_case(key))
        {
            return Err((i, "已经有同名的了"));
        }
        current.insert(name, value);
    }
    if current.len() + usize::from(scalar) > MAX_EXTRA_FIELDS {
        return Err((MAX_EXTRA_FIELDS - 1, "保险箱项目字段格式无效"));
    }
    if t == Template::Custom && current.is_empty() && !scalar {
        return Err((0, ""));
    }
    // Send only edits. A rename removes the old spelling, preserving the supplied case.
    for (name, value) in saved {
        match current.get(name) {
            Some(&now) if now == value => {
                current.remove(name);
            }
            None => {
                current.insert(name, "");
            }
            _ => {}
        }
    }
    if scalar && let Some(value) = entered(s, "value") {
        current.insert("value", value);
    }
    Ok(current)
}

fn extra_fields(
    s: &State,
    k: &Kit,
    disabled: bool,
    can_submit: bool,
    submit: impl Fn(&mut State) + Clone + 'static,
) -> El {
    let mut body = col().w_full().gap(9.0);
    for i in extra_rows(s) {
        let name_id = extra_key(i, "name");
        let name_bind = name_id.clone();
        let name = panels::input_well(s, k, &name_id, "字段名称", "", |input| {
            input
                .disabled(disabled)
                .on_edit(move |s: &mut State| vault_edit(s, &name_bind, ""))
                .on_submit(panels::on_submit(can_submit, submit.clone()))
        });
        let has_saved = s
            .edits
            .get(&extra_key(i, "saved-value"))
            .is_some_and(|saved| !saved.text.is_empty());
        let placeholder = if has_saved {
            tr("留空保留原值")
        } else {
            String::new()
        };
        let secret = key_input(
            s,
            k,
            &extra_key(i, "value"),
            &tr("密钥"),
            &placeholder,
            disabled,
            panels::on_submit(can_submit, submit.clone()),
        );
        let remove = super::icon_button_off(
            format!("vault-extra-remove-{i}"),
            tr("移除"),
            &icons::MINUS,
            32.0,
            k,
            disabled,
            move |s| {
                s.edits.remove(DELETE);
                s.edits.remove(&extra_key(i, "name"));
                s.edits.remove(&extra_key(i, "value"));
                // The next field added takes this row. Only the saved name stays, to delete it.
                s.edits.remove(&extra_key(i, "saved-value"));
            },
        );
        // Wrap the pair as a unit in a narrow panel, keeping the remove key beside its value.
        let value = row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(secret.w(0.0).min_w(0.0).grow(1.0))
            .child(remove);
        // As wide as each other, so both labels move above their controls at once.
        let field = |label, control| {
            super::field::field(k, tr(label), false, control)
                .min_w(0.0)
                .grow(1.0)
                .flex_basis(212.0)
        };
        body = body.child(
            row()
                .w_full()
                .gap(8.0)
                .flex_wrap()
                .key(format!("vault-extra-{i}"))
                .child(field("字段名称", name))
                .child(field("密钥", value)),
        );
    }
    let full = extra_rows(s).count() + usize::from(scalar_field(s)) >= MAX_EXTRA_FIELDS;
    body.child(
        panels::line_action(
            k,
            "vault-add-field",
            "添加字段",
            disabled || full,
            add_extra,
        )
        .self_start(),
    )
}

/// The first field whose value cannot be saved as it is.
fn template_invalid(s: &State, t: Template) -> Option<&'static str> {
    t.fields().iter().map(|&(key, _)| key).find(|key| {
        !s.edits.contains_key(&removal_key(key))
            && entered(s, key).is_some_and(|value| {
                let value = if t.sensitive(key) {
                    value
                } else {
                    value.trim()
                };
                !vault_templates::valid(key, value)
            })
    })
}

fn template_error(s: &State, t: Template, existing: bool) -> Option<&'static str> {
    if let Some(key) = template_invalid(s, t) {
        return Some(match key {
            "address" => "邮箱地址不对。",
            "port" | "in_port" | "out_port" => "端口须为 1–65535 的数字",
            "in_host" | "out_host" | "host" | "base_url" => "服务器地址无效。",
            "private_key" => "这不是密钥文件",
            _ => "保险箱项目字段格式无效",
        });
    }
    template_blank(s, t, existing)
        .map(|_| "")
        .or_else(|| extra_changes(s, t).err().map(|(_, said)| said))
}

/// The first field that has to be filled in and is not.
fn template_blank(s: &State, t: Template, existing: bool) -> Option<&'static str> {
    t.fields().iter().map(|&(key, _)| key).find(|key| {
        !s.edits.contains_key(&removal_key(key))
            && entered(s, key).is_none()
            && !t.optional(key)
            && ((!existing && t.default_value(key).is_empty())
                || (existing && s.edits.contains_key(&loaded_key(key))))
    })
}

fn switch_mail_template(s: &mut State, from: Template, to: Template) {
    if from == to {
        return;
    }
    set_text(s, KIND, to.id());
    if s.edits
        .get(FILTER)
        .is_some_and(|edit| edit.text == from.id())
    {
        set_text(s, FILTER, to.id());
    }
    let old_in_port = from.default_value("in_port");
    let new_in_port = to.default_value("in_port");
    for &(key, _) in to.fields() {
        let id = input_key(key);
        if let Some(existing) = s.edits.get_mut(&id) {
            existing.set_secure(to.sensitive(key));
            if key == "in_port"
                && (existing.text.trim().is_empty() || existing.text.trim() == old_in_port)
            {
                existing.text = new_in_port.into();
            }
        } else {
            let mut edit = TextEdit::new(to.default_value(key));
            edit.set_secure(to.sensitive(key));
            s.edits.insert(id, edit);
        }
    }
    for &(key, _) in from.fields() {
        if !to.fields().iter().any(|(k, _)| *k == key) {
            s.edits.remove(&input_key(key));
        }
    }
}

fn credential_fields(
    s: &State,
    k: &Kit,
    t: Template,
    disabled: bool,
    existing: bool,
    can_submit: bool,
    submit: impl Fn(&mut State) + Clone + 'static,
) -> El {
    let loaded_done = s.edits.contains_key(LOADED_DONE);
    let field = |(key, label): (&'static str, &'static str)| {
        let id = input_key(key);
        let bind = id.clone();
        let submit = panels::on_submit(can_submit, submit.clone());
        let remove = removal_key(key);
        let removed = s.edits.contains_key(&remove);
        let input_disabled = disabled
            || removed
            || (key == "out_port" && s.edits.contains_key(&removal_key("out_host")));
        let label = if key == "private_key" {
            format!("{} (.p8)", tr("私钥"))
        } else {
            tr(label)
        };
        let placeholder = if input_disabled {
            "—".to_owned()
        } else if existing && (t.sensitive(key) || !loaded_done) {
            tr("留空保留原值")
        } else if key == "user" {
            tr("留空使用邮箱地址")
        } else {
            t.default_value(key).into()
        };
        let control = if t.sensitive(key) {
            key_input(s, k, &id, &label, &placeholder, input_disabled, submit)
        } else {
            let edit = s.edit(&id);
            theme::well_state(
                k,
                TextInput::new(&edit)
                    .label(&label)
                    .placeholder(&placeholder)
                    .disabled(input_disabled)
                    .width(None)
                    .on_edit(move |s: &mut State| vault_edit(s, &bind, ""))
                    .on_submit(submit)
                    .plain()
                    .build(k),
                crate::view::field::state(s, &id, &edit),
            )
        };
        let optional = t.optional(key) && key != "out_port";
        let can_remove = existing
            && optional
            && entered(s, key).is_none()
            && (t.sensitive(key) || !loaded_done || s.edits.contains_key(&loaded_key(key)));
        let control = control.key(id);
        let control = if can_remove {
            let action = super::icon_button_off(
                format!("vault-remove-{key}"),
                tr(if removed { "恢复" } else { "移除" }),
                if removed { &icons::UNDO } else { &icons::MINUS },
                32.0,
                k,
                disabled,
                move |s| {
                    s.edits.remove(DELETE);
                    if removed {
                        s.edits.remove(&remove);
                    } else {
                        set_text(s, &remove, "1");
                    }
                },
            );
            row()
                .w_full()
                .center_y()
                .gap(6.0)
                .child(control.w(0.0).min_w(0.0).grow(1.0))
                .child(action)
        } else {
            control
        };
        crate::view::field::field(k, label, optional && key != "user", control)
    };
    let mut rows = Vec::new();
    if !existing && matches!(t, Template::Imap | Template::Pop3 | Template::Smtp) {
        let protocols = [
            (Template::Imap, "vault-protocol-imap", "IMAP".to_owned()),
            (Template::Pop3, "vault-protocol-pop3", "POP3".to_owned()),
            (Template::Smtp, "vault-protocol-smtp", tr("发信（SMTP）")),
        ];
        let switcher = tabs::choices(k, "vault-mail-protocol", "邮箱").children(protocols.map(
            |(target, key, caption)| {
                tabs::choice_on(
                    k,
                    "vault-mail-protocol",
                    key,
                    &caption,
                    t == target,
                    disabled,
                    move |s| switch_mail_template(s, t, target),
                )
            },
        ));
        rows.push(row().w_full().min_w(0.0).scroll_x().child(switcher));
    }
    rows.extend(t.fields().iter().copied().map(field));
    super::divided(k, rows).gap(6.5)
}

fn form(s: &State, k: &Kit, scope: Scope<'_>, rows: &[Item<'_>], draft: Draft) -> El {
    if scope == Scope::Shared
        && draft.existing
        && (!s.edits.contains_key(SHARED_EDIT) || !s.hooks.session().is_team_admin(s))
    {
        return shared_details(s, k, draft);
    }
    let title = value(s, NAME, "");
    let title = title.trim();
    let generating = s.edits.contains_key(SSH_GENERATE);
    let generate_pending = s.edits.contains_key(SSH_GENERATE_PENDING);
    let public_key = s.edits.get(SSH_PUBLIC_KEY);
    let disabled = !scope.may_manage(s) || generate_pending;
    let confirming_delete = draft.existing && s.edits.contains_key(DELETE);
    let cancel_button = theme::Button::new(tr("取消"))
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Ghost)
        .disabled(s.busy || generate_pending)
        .on_press(move |s| {
            if confirming_delete {
                s.edits.remove(DELETE);
            } else {
                close_form(s);
            }
        })
        .build(k)
        .key("company-vault-cancel");
    if draft.needs_fields(s) {
        // Only show an editor once the masked fields have been read. A retry must
        // use the same scoped prefill path, never the explicit reveal action.
        let mut content = theme::card(k)
            .key("vault-prefill")
            .w_full()
            .max_w(660.0)
            .padding(16.0)
            .gap(8.0)
            .child(
                text(title.to_owned())
                    .font(font(k, 15.0, 600.0))
                    .color(k.c.text_base)
                    .truncate(),
            );
        if s.edits.contains_key(PREFILL_TICKET) {
            content = content.child(reading(s, k));
        } else {
            let target = scope.owned();
            content = content.child(
                row()
                    .w_full()
                    .center_y()
                    .gap(8.0)
                    .child(
                        super::field::field_error(k, tr("无法读取项目"))
                            .key("vault-read-error")
                            .grow(1.0),
                    )
                    .child(panels::line_action(
                        k,
                        "vault-retry",
                        "重试",
                        disabled,
                        move |s| request_prefill(s, target.borrowed(), &draft),
                    )),
            );
        }
        return content.child(
            row()
                .w_full()
                .gap(8.0)
                .flex_wrap()
                .justify_end()
                .child(cancel_button),
        );
    }
    let name_needed = draft.kind.is_key() && scope.bot().is_some();
    let duplicate = name_needed
        && rows.iter().any(|item| {
            item.kind.is_key()
                && (item.title == title
                    || matches!(scope, Scope::PersonalBot(_))
                        && item.title.eq_ignore_ascii_case(title))
                && (item.id != draft.id || item.legacy != draft.legacy)
        });
    let bad_name = name_needed && !title.is_empty() && !valid_team_key(title);
    let ssh = !generating && draft.ssh_available(s, scope);
    let ssh_rows = if ssh { ssh_rows(s) } else { Vec::new() };
    let converting = draft.existing && !ssh_rows.is_empty() && !s.edits.contains_key(SSH_ORIGINAL);
    let missing_card_number =
        !generating && draft.kind == Kind::Card && !draft.existing && entered(s, "value").is_none();
    let template = draft.template(s);
    let missing_value = !generating
        && ((draft.legacy || (!draft.existing && template.is_none()) || converting)
            && !draft
                .kind
                .private_fields()
                .any(|(key, _)| entered(s, key).is_some())
            || missing_card_number);
    let targets = ssh.then(|| ssh_targets(s, &ssh_rows));
    let ssh_missing = ssh.then(|| ssh_blank(s, &ssh_rows)).flatten();
    let ssh_error = ssh_rows
        .iter()
        .find_map(|&row| invalid_ssh_field(s, row).map(|field| (row, field)));
    let checks_ssh = targets.flatten().is_some_and(|targets| {
        !targets.is_empty()
            && (ssh_connections(targets) != ssh_connections(saved_ssh_targets(s))
                || entered(s, "value").is_some())
    });
    let credential_editable = draft.credential_editable(s, scope);
    let problem = template.and_then(|t| template_error(s, t, draft.existing));
    let empty_custom =
        template == Some(Template::Custom) && extra_rows(s).next().is_none() && !scalar_field(s);
    let missing_extra = template.and_then(|_| extra_blank(s));
    // What Save still waits for, first field first.
    let missing = if title.is_empty() {
        Some(NAME.to_owned())
    } else if missing_card_number {
        Some(input_key("value"))
    } else if missing_value {
        draft
            .kind
            .private_fields()
            .next()
            .map(|(key, _)| input_key(key))
    } else if let Some(key) = template
        .and_then(|t| template_blank(s, t, draft.existing))
        .map(input_key)
    {
        Some(key)
    } else if let Some(key) = missing_extra {
        Some(key)
    } else {
        ssh_missing.as_ref().map(|(_, key)| key.clone())
    };
    let details = draft.existing && !draft.legacy && !s.edits.contains_key(SSH_ORIGINAL);
    let visible = s.edits.contains_key(VIEWED);
    let show_save = !(details && visible) && !confirming_delete;
    let can_submit = show_save && !disabled && (!draft.legacy || credential_editable);
    let problem_field = template.and_then(|t| {
        problem
            .is_some_and(|msg| !msg.is_empty())
            .then(|| {
                template_invalid(s, t).map(input_key).or_else(|| {
                    let (row, _) = extra_changes(s, t).err()?;
                    Some(extra_key(row, "name"))
                })
            })
            .flatten()
    });
    let target = scope.owned();
    let (path, reply) = draft.request(scope);
    let save_draft = draft.clone();
    let del_target = target.clone();
    let detail_target = target.clone();
    let submit = move |s: &mut State| save(s, target.borrowed(), &save_draft);
    let missing_for_submit = missing.clone();
    let ssh_missing_for_submit = ssh_missing.clone();
    let missing_secure = missing.as_deref().is_some_and(|key| {
        key == SECRET
            || key.ends_with("-value")
            || template.is_some_and(|t| {
                t.fields()
                    .iter()
                    .any(|&(field, _)| input_key(field) == key && t.sensitive(field))
            })
    });
    let try_submit = move |s: &mut State| {
        if !can_submit {
            return;
        }
        if duplicate || bad_name {
            super::field::ask_for(s, NAME, |s| s.edit_mut(NAME));
            return;
        }
        if let Some((row, field)) = ssh_error {
            set_text(s, SSH_ACTIVE, &row.to_string());
            let key = ssh_field(row, field);
            super::field::ask_for(s, &key, |s| s.edit_mut(&key));
            return;
        }
        if problem.is_some_and(|msg| !msg.is_empty()) {
            if let Some(key) = &problem_field {
                super::field::ask_for(s, key, |s| s.edit_mut(key));
            }
            return;
        }
        if let Some(key) = &missing_for_submit {
            if let Some((row, ssh_key)) = &ssh_missing_for_submit
                && ssh_key == key
            {
                set_text(s, SSH_ACTIVE, &row.to_string());
            }
            super::field::ask_for(s, key, |s| {
                let edit = s.edit_mut(key);
                if missing_secure {
                    edit.set_secure(true);
                }
                edit
            });
            return;
        }
        if empty_custom {
            add_extra(s);
            let key = extra_key(0, "name");
            super::field::ask_for(s, &key, |s| s.edit_mut(&key));
            return;
        }
        submit(s);
    };
    let view_button = (details && scope != Scope::Shared).then(|| {
        let pending = s.edits.contains_key(VIEW_TICKET);
        let detail_draft = draft.clone();
        let label = tr(if visible { "隐藏" } else { "查看" });
        let glyph = if visible {
            &panels::icons::EYE_OFF
        } else {
            &panels::icons::EYE
        };
        super::icon_key::icon_key_corner(
            "vault-view",
            label.clone(),
            glyph,
            panels::HEADING_KEY,
            crate::theme::radius::XS,
            k,
            super::icon_key::Look::default().disabled((!visible && disabled) || pending),
            move |s| {
                if visible {
                    hide_details(s);
                } else {
                    request_details(s, detail_target.borrowed(), &detail_draft);
                }
            },
        )
        .help(label)
    });
    let delete_button = draft.existing.then(|| {
        let confirm = confirming_delete;
        let del_draft = draft.clone();
        let builder = theme::Button::new(tr(if confirm { "确认删除" } else { "删除" }))
            .control_size(ControlSize::Small);
        let builder = if confirm {
            builder.variant(ButtonVariant::Danger)
        } else {
            builder.danger_ghost()
        };
        builder
            .disabled(disabled)
            .on_press(move |s| {
                let scope = del_target.borrowed();
                if !scope.may_manage(s) || !del_draft.is_open(s, scope) {
                    return;
                }
                if confirm && s.edits.contains_key(DELETE) {
                    s.edits.remove(DELETE);
                    s.error = None;
                    s.dispatch(Action::team_page(path.clone(), TeamChange::Delete, reply));
                } else {
                    set_text(s, DELETE, "1");
                }
            })
            .build(k)
            .key(DELETE)
    });
    let name_placeholder = if name_needed {
        match draft.kind {
            Kind::Ssh => "DEPLOY_KEY",
            Kind::Credential(Template::Imap | Template::Pop3 | Template::Smtp) => "MAIL_ACCOUNT",
            Kind::Credential(Template::Database) => "DATABASE",
            Kind::Credential(Template::Cloud) => "CLOUD_CREDENTIALS",
            Kind::Credential(Template::OAuth) => "OAUTH_CLIENT",
            _ => "API_KEY",
        }
    } else {
        ""
    };
    let name_field = if draft.legacy {
        muted(draft.id.as_str(), k)
    } else {
        field_with(s, k, NAME, "名称", "", |input| {
            let input = if name_placeholder.is_empty() {
                input
            } else {
                input.placeholder(name_placeholder)
            };
            input
                .on_edit(|s: &mut State| vault_edit(s, NAME, ""))
                .on_submit(panels::on_submit(can_submit, try_submit.clone()))
                .disabled(disabled)
        })
    };
    let mut body = theme::card(k)
        .key("vault-editor")
        .w_full()
        .max_w(660.0)
        .padding(16.0)
        .gap(6.5)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.0)
                .child(
                    rune::icon(
                        if generating {
                            &icons::VAULT_KEY_PLUS
                        } else {
                            draft.kind.glyph()
                        },
                        16.0,
                    )
                    .color(k.c.icon_base)
                    .a11y_hidden(),
                )
                .child(
                    text(tr(if generating {
                        "生成 SSH 密钥"
                    } else {
                        draft.kind.label()
                    }))
                    .font(font(k, 15.0, 600.0))
                    .color(k.c.text_base)
                    .min_w(0.0)
                    .grow(1.0),
                )
                .children(view_button),
        )
        .child(theme::hairline(k));
    body = body
        .child(name_field)
        .children(duplicate.then(|| crate::view::field::field_error(k, tr("已经有同名的了"))))
        .children(bad_name.then(|| {
            crate::view::field::field_error(
                k,
                tr("密钥名须以字母或下划线开头，最多 64 个字母、数字、下划线、点或连字符"),
            )
        }));
    if details && visible {
        body = body
            .child(crate::theme::hairline(k))
            .child(detail_fields(s, k, draft.kind));
    } else if let Kind::Credential(t) = draft.kind {
        body = body.child(theme::hairline(k)).child(credential_fields(
            s,
            k,
            t,
            disabled,
            draft.existing,
            can_submit,
            try_submit.clone(),
        ));
    } else if !generating && public_key.is_none() && credential_editable {
        for (key, label) in draft.kind.private_fields() {
            let mut row = secret_input(
                s,
                k,
                (key, label),
                draft.kind.sensitive(key),
                disabled,
                draft.existing && !converting,
                panels::on_submit(can_submit, try_submit.clone()),
            );
            if converting && key == "value" {
                row = row.help(tr(
                    "请填入新生成的部署专用私钥，并在目标服务器撤销旧公钥授权。",
                ));
            }
            body = body.child(crate::theme::hairline(k)).child(row);
        }
    }
    let extras = match draft.kind {
        Kind::Key => {
            !draft.legacy
                && public_key.is_none()
                && ssh_rows.is_empty()
                && !s.edits.contains_key(SSH_ORIGINAL)
        }
        Kind::Credential(t) => t != Template::Apple,
        _ => false,
    };
    if extras && !visible {
        body = body.child(extra_fields(s, k, disabled, can_submit, try_submit.clone()));
    }
    if !visible && let Some(msg) = problem.filter(|msg| !msg.is_empty()) {
        body = body.child(crate::view::field::field_error(k, tr(msg)));
    }
    if let Some(key) = public_key {
        body = body.child(crate::theme::hairline(k)).child(
            col()
                .w_full()
                .gap(6.0)
                .child(
                    text(tr("SSH 公钥"))
                        .font(font(k, 12.0, 500.0))
                        .color(k.c.text_muted),
                )
                .child(crate::view::copy_field::copy_field(
                    s,
                    k,
                    "vault-copy-deployment-public-key",
                    "SSH 公钥",
                    &key.text,
                )),
        );
    }
    if ssh {
        body = body.child(theme::hairline(k)).child(ssh_settings(
            s,
            k,
            scope,
            &draft,
            &ssh_rows,
            (disabled, can_submit),
            try_submit.clone(),
        ));
    }
    let save_button = show_save.then(|| {
        small_primary(
            k,
            "company-vault-save",
            if generating {
                "生成 SSH 密钥"
            } else if checks_ssh {
                "保存并测试连接"
            } else {
                "保存"
            },
            !can_submit,
            try_submit,
        )
    });
    let (left_delete, right_confirm_delete) = if confirming_delete {
        (None, delete_button)
    } else {
        (delete_button, None)
    };
    body.child(theme::hairline(k)).child(
        row()
            .w_full()
            .center_y()
            .flex_wrap()
            .gap(8.0)
            .children(left_delete)
            .child(rune::el().grow(1.0))
            .child(cancel_button)
            .children(right_confirm_delete)
            .children(save_button),
    )
}

fn detail_fields(s: &State, k: &Kit, kind: Kind) -> El {
    let rows = kind
        .private_fields()
        .filter_map(|(key, label)| detail_line(s, k, key, label))
        .chain((0..MAX_EXTRA_FIELDS).filter_map(|i| {
            let name = s.edits.get(&format!("{VIEW_FIELD}extra-{i}-name"))?;
            detail_line(s, k, &format!("extra-{i}"), &name.text)
        }))
        .collect();
    super::divided(k, rows)
        .gap(3.5)
        .key("vault-details")
        .instant_changes()
}

fn shared_details(s: &State, k: &Kit, draft: Draft) -> El {
    let kind = draft.kind;
    let visible = s.edits.contains_key(VIEWED);
    let pending = s.edits.contains_key(VIEW_TICKET);
    let back = super::icon_button(
        "company-vault-cancel",
        tr("返回"),
        &icons::ARROW_LEFT,
        28.0,
        k,
        close_form,
    );
    let retry_row = (!visible && !pending).then(|| {
        // Opening a shared item already requested its details.
        row()
            .w_full()
            .center_y()
            .gap(8.0)
            .child(
                super::field::field_error(k, tr("无法读取项目"))
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(
                theme::Button::new(tr("重试"))
                    .compact()
                    .variant(ButtonVariant::Neutral)
                    .disabled(!Scope::Shared.may_view(s))
                    .on_press(move |s| request_details(s, Scope::Shared, &draft))
                    .build(k)
                    .key("vault-view"),
            )
    });
    let edit_key = s.hooks.session().is_team_admin(s).then(|| {
        super::icon_button_off(
            "vault-edit-shared",
            tr("编辑"),
            &panels::icons::PENCIL,
            panels::HEADING_KEY,
            k,
            !Scope::Shared.may_manage(s) || (matches!(kind, Kind::Credential(_)) && !visible),
            |s| {
                if Scope::Shared.may_manage(s) {
                    hide_details(s);
                    set_text(s, SHARED_EDIT, "1");
                }
            },
        )
    });
    theme::card(k)
        .key("vault-editor")
        .w_full()
        .max_w(660.0)
        .padding(16.0)
        .gap(5.5)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.0)
                .child(back)
                .child(
                    text(value(s, NAME, ""))
                        .font(font(k, 15.0, 600.0))
                        .color(k.c.text_base)
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    row()
                        .center_y()
                        .gap(5.0)
                        .child(
                            rune::icon(kind.glyph(), 14.0)
                                .color(k.c.icon_base)
                                .a11y_hidden(),
                        )
                        .child(
                            text(tr(kind.label()))
                                .font(font(k, 12.0, 400.0))
                                .color(k.c.text_muted),
                        ),
                )
                .children(edit_key),
        )
        .children(pending.then(|| reading(s, k)))
        .children(retry_row)
        .children(visible.then(|| theme::hairline(k)))
        .children(visible.then(|| detail_fields(s, k, kind)))
}

fn ssh_field(row: usize, field: &str) -> String {
    format!("{SSH_ROW}{row}-{field}")
}

fn ssh_rows(s: &State) -> Vec<usize> {
    let mut rows = s
        .edits
        .keys()
        .filter_map(|key| {
            key.strip_prefix(SSH_ROW)?
                .strip_suffix("-name")?
                .parse()
                .ok()
        })
        .collect::<Vec<_>>();
    rows.sort_unstable();
    rows
}

fn add_ssh_target(s: &mut State) {
    s.edits.remove(DELETE);
    let row = ssh_rows(s).last().map_or(0, |row| row + 1);
    set_text(s, &ssh_field(row, "name"), "");
    set_text(s, SSH_ACTIVE, &row.to_string());
}

// Manual saves need the OpenSSH public key. A fingerprint is only useful during import.
fn valid_ssh_host_key(raw: &str) -> bool {
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    fn field<'a>(bytes: &mut &'a [u8]) -> Option<&'a [u8]> {
        let (length, rest) = bytes.split_first_chunk::<4>()?;
        let (field, tail) = rest.split_at_checked(u32::from_be_bytes(*length) as usize)?;
        *bytes = tail;
        Some(field)
    }

    let line = raw.trim();
    if line.len() > 8192 || line.bytes().any(|b| b.is_ascii_control() && b != b'\t') {
        return false;
    }
    let mut parts = line.split_ascii_whitespace();
    let (Some(kind), Some(encoded)) = (parts.next(), parts.next()) else {
        return false;
    };
    let Ok(decoded) = STANDARD.decode(encoded) else {
        return false;
    };
    let mut data = decoded.as_slice();
    if field(&mut data) != Some(kind.as_bytes()) {
        return false;
    }
    let complete = match kind {
        "ssh-ed25519" => field(&mut data).is_some_and(|key| key.len() == 32),
        "ssh-rsa" => (0..2).all(|_| field(&mut data).is_some_and(|part| !part.is_empty())),
        "ecdsa-sha2-nistp256" | "ecdsa-sha2-nistp384" | "ecdsa-sha2-nistp521" => {
            field(&mut data) == kind.strip_prefix("ecdsa-sha2-").map(str::as_bytes)
                && field(&mut data).is_some_and(|point| !point.is_empty())
        }
        _ => false,
    };
    complete && data.is_empty()
}

fn invalid_ssh_field(s: &State, row: usize) -> Option<&'static str> {
    let port = value(s, &ssh_field(row, "port"), "22");
    let port = port.trim();
    if !port.is_empty() && port.parse::<u16>().ok().filter(|p| *p > 0).is_none() {
        return Some("port");
    }
    let key = value(s, &ssh_field(row, "host_key"), "");
    (!key.trim().is_empty() && !valid_ssh_host_key(&key)).then_some("host_key")
}

fn ssh_blank(s: &State, rows: &[usize]) -> Option<(usize, String)> {
    for &row in rows {
        let name_key = ssh_field(row, "name");
        if value(s, &name_key, "").trim().is_empty() {
            return Some((row, name_key));
        }
        for (property, _, initial) in SSH_FIELDS {
            let key = ssh_field(row, property);
            if value(s, &key, initial).trim().is_empty() {
                return Some((row, key));
            }
        }
    }
    None
}

fn saved_ssh_targets(s: &State) -> Vec<Value> {
    let mut saved: Vec<Value> = s
        .edits
        .get(SSH_ORIGINAL)
        .and_then(|saved| serde_json::from_str(&saved.text).ok())
        .unwrap_or_default();
    for connection in &mut saved {
        if let Some(target) = connection["target"].as_object_mut() {
            target.remove("script");
            if target.get("shell") == Some(&Value::Bool(false)) {
                target.remove("shell");
            }
        }
    }
    saved
}

fn ssh_connections(mut targets: Vec<Value>) -> Vec<Value> {
    for connection in &mut targets {
        if let Some(target) = connection["target"].as_object_mut() {
            target.remove("production");
        }
    }
    targets
}

fn ssh_connection(s: &State, row: usize) -> Option<Value> {
    let mut target = json!({});
    for (property, _, initial) in SSH_FIELDS {
        let entered = value(s, &ssh_field(row, property), initial);
        let entered = entered.trim();
        target[property] = match property {
            "port" => json!(entered.parse::<u16>().ok().filter(|port| *port > 0)?),
            "host_key" if !valid_ssh_host_key(entered) => return None,
            _ if entered.is_empty() => return None,
            _ => json!(entered),
        };
    }
    if value(s, &ssh_field(row, "shell"), "") == "true" {
        target["shell"] = json!(true);
    }
    Some(target)
}

fn ssh_targets(s: &State, rows: &[usize]) -> Option<Vec<Value>> {
    let mut targets = Vec::with_capacity(rows.len());
    for &row in rows {
        let name = value(s, &ssh_field(row, "name"), "");
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        let mut target = ssh_connection(s, row)?;
        match value(s, &ssh_field(row, "production"), "").as_str() {
            "true" => target["production"] = json!(true),
            "false" => target["production"] = json!(false),
            _ => {}
        }
        targets.push(json!({"name":name,"target":target}));
    }
    Some(targets)
}

fn ssh_setting_row(
    k: &Kit,
    key: &'static str,
    title: String,
    caption: String,
    checked: bool,
    disabled: bool,
    on_toggle: impl Fn(&mut State) + 'static,
) -> El {
    crate::view::list_row::switch_row(k, key, title, checked, disabled, on_toggle)
        .px(0.0)
        .help(caption)
}

fn ssh_settings(
    s: &State,
    k: &Kit,
    scope: Scope<'_>,
    draft: &Draft,
    rows: &[usize],
    (disabled, can_submit): (bool, bool),
    submit: impl Fn(&mut State) + Clone + 'static,
) -> El {
    let active = value(s, SSH_ACTIVE, "")
        .parse::<usize>()
        .ok()
        .filter(|row| rows.contains(row))
        .or_else(|| rows.first().copied());
    let add_label = tr(if rows.is_empty() {
        "添加 SSH 连接"
    } else {
        "添加连接"
    });
    let add_button = super::icon_key::icon_key_corner(
        "vault-ssh-add",
        add_label,
        &icons::PLUS,
        panels::HEADING_KEY,
        crate::theme::radius::XS,
        k,
        super::icon_key::Look::accent().disabled(disabled),
        add_ssh_target,
    );
    let sub_actions = active.map(|active| {
        let mut sub_actions = row().center_y().gap(6.0);
        if draft.existing && s.edits.contains_key(SSH_ORIGINAL) && entered(s, "value").is_none() {
            let target = ssh_connection(s, active);
            let pending_row = s
                .edits
                .get(SSH_PENDING)
                .and_then(|pending| serde_json::from_str::<(usize, Value)>(&pending.text).ok())
                .map(|(row, _)| row);
            let any_testing = s.edits.contains_key(SSH_PENDING);
            let testing = pending_row == Some(active);
            let tested = target.as_ref().is_some_and(|target| {
                s.edits
                    .get(&ssh_field(active, "tested"))
                    .and_then(|edit| serde_json::from_str::<Value>(&edit.text).ok())
                    .as_ref()
                    == Some(target)
            });
            let item = draft.clone();
            let target_scope = scope.owned();
            if tested {
                sub_actions = sub_actions.child(
                    text(tr("SSH 连接成功"))
                        .font(font(k, 12.0, 400.0))
                        .color(k.c.text_muted),
                );
            }
            sub_actions = sub_actions.child(
                theme::Button::new(tr("测试连接"))
                    .compact()
                    .variant(ButtonVariant::Ghost)
                    .disabled(disabled || target.is_none() || any_testing)
                    .loading(testing)
                    .on_press(move |s| {
                        let scope = target_scope.borrowed();
                        if !scope.may_manage(s)
                            || !item.ssh_available(s, scope)
                            || !s.edits.contains_key(SSH_ORIGINAL)
                            || !s.edits.contains_key(&ssh_field(active, "name"))
                            || !item.is_open(s, scope)
                            || entered(s, "value").is_some()
                            || s.edits.contains_key(SSH_PENDING)
                        {
                            return;
                        }
                        let Some(target) = ssh_connection(s, active) else {
                            return;
                        };
                        let (path, _) = item.request(scope);
                        set_text(s, SSH_PENDING, &json!([active, target]).to_string());
                        s.edits.remove(&ssh_field(active, "tested"));
                        s.error = None;
                        s.dispatch(Action::team_page(
                            format!("{path}/ssh-test"),
                            TeamChange::Post(target),
                            SSH_TEST_RESULT,
                        ));
                    })
                    .build(k)
                    .key("vault-ssh-test"),
            );
        }
        sub_actions.child(super::icon_button_off_corner(
            "vault-ssh-remove",
            tr("移除 SSH 连接"),
            &icons::TRASH_2,
            panels::HEADING_KEY,
            crate::theme::radius::XS,
            k,
            disabled,
            move |s| {
                s.edits.remove(DELETE);
                let prefix = ssh_field(active, "");
                s.edits.retain(|key, _| !key.starts_with(&prefix));
                s.edits.remove(SSH_ACTIVE);
            },
        ))
    });
    let mut heading_row = row().w_full().center_y().flex_wrap().gap(6.0).child(
        text(tr("SSH / SFTP"))
            .font(font(k, 13.0, 600.0))
            .color(k.c.text_base)
            .min_w(0.0)
            .grow(1.0),
    );
    let mut tab_sub_actions = None;
    if rows.len() > 1 {
        tab_sub_actions = sub_actions;
    } else if let Some(actions) = sub_actions {
        heading_row = heading_row.child(actions);
    }
    let mut block = col()
        .w_full()
        .gap(10.0)
        .key("vault-ssh-settings")
        .child(heading_row.child(add_button));
    if rows.len() > 1 {
        let choices =
            tabs::choices(k, "vault-ssh-targets", "SSH / SFTP").children(rows.iter().map(|&row| {
                let name = value(s, &ssh_field(row, "name"), "");
                let label = if name.trim().is_empty() {
                    tr("SSH 服务器")
                } else {
                    name
                };
                tabs::choice_on(
                    k,
                    "vault-ssh-targets",
                    &ssh_field(row, "choose"),
                    &label,
                    active == Some(row),
                    disabled,
                    move |s| set_text(s, SSH_ACTIVE, &row.to_string()),
                )
            }));
        block = block.child(
            row()
                .w_full()
                .center_y()
                .gap(8.0)
                .flex_wrap()
                .justify_end()
                .child(
                    row()
                        .grow(1.0)
                        .flex_basis(180.0)
                        .min_w(0.0)
                        .scroll_x()
                        .child(choices),
                )
                .children(tab_sub_actions),
        );
    }
    let Some(active) = active else {
        return block;
    };
    let [host, port, user, remaining @ ..] = SSH_FIELDS;
    let field = |(property, label, initial): (&'static str, &'static str, &'static str)| {
        let key = ssh_field(active, property);
        let bind = key.clone();
        let default = initial.to_owned();
        field_with(s, k, &key, label, initial, |input| {
            let input = if property == "host_key" {
                input.placeholder("ssh-ed25519 …")
            } else {
                input
            };
            input
                .disabled(disabled)
                .on_edit(move |s: &mut State| vault_edit(s, &bind, &default))
                .on_submit(panels::on_submit(can_submit, submit.clone()))
        })
    };
    let shell_field = ssh_field(active, "shell");
    let shell_on = value(s, &shell_field, "") == "true";
    let shell_row = ssh_setting_row(
        k,
        "vault-ssh-shell",
        tr("允许 SSH 远程命令"),
        tr(if shell_on { "SSH + SFTP" } else { "仅 SFTP" }),
        shell_on,
        disabled,
        move |s| {
            s.edits.remove(DELETE);
            set_text(s, &shell_field, if shell_on { "false" } else { "true" });
        },
    );
    let production_field = ssh_field(active, "production");
    let production = value(s, &production_field, "") == "true";
    let production_row = ssh_setting_row(
        k,
        "vault-ssh-production",
        tr("正式环境"),
        tr(if production {
            "需管理员批准"
        } else {
            "按 Bot 的批准方式"
        }),
        production,
        disabled,
        move |s| {
            s.edits.remove(DELETE);
            set_text(
                s,
                &production_field,
                if production { "false" } else { "true" },
            );
        },
    );
    let invalid = invalid_ssh_field(s, active);
    let mut connection_card = col()
        .w_full()
        .gap(4.5)
        .child(theme::hairline(k))
        .child(field(("name", "服务器名称", "")));
    for spec in [host, port, user].into_iter().chain(remaining) {
        connection_card = connection_card.child(theme::hairline(k)).child(field(spec));
        if invalid == Some(spec.0) {
            let error = if spec.0 == "port" {
                "端口须为 1–65535 的数字"
            } else {
                "保险箱项目字段格式无效"
            };
            connection_card = connection_card.child(
                crate::view::field::field_error(k, tr(error)).key("vault-ssh-validation-hint"),
            );
        }
    }
    let connection_card = connection_card
        .child(theme::hairline(k))
        .child(shell_row)
        .child(theme::hairline(k))
        .child(production_row);
    block.child(connection_card)
}

fn detail_line(s: &State, k: &Kit, field: &str, label: &str) -> Option<El> {
    let key = format!("{VIEW_FIELD}{field}");
    let value = s.edits.get(&key)?;
    let label = match field {
        "in_port" => format!("{} {}", tr("收信服务器"), tr(label)),
        "out_port" => format!("{} {}", tr("发信服务器"), tr(label)),
        "private_key" => format!("{} (.p8)", tr("私钥")),
        _ if field.starts_with("extra-") => label.to_owned(),
        _ => tr(label),
    };
    let label = text(label).wrap_anywhere();
    let copy_key = format!("vault-copy-{field}");
    let copied = s.copied(&copy_key);
    let copy_id = copy_key.clone();
    let copy = super::icon_key::icon_key_corner_tx(
        copy_key,
        tr(if copied { "已复制" } else { "复制" }),
        if copied { &icons::CHECK } else { &icons::COPY },
        28.0,
        crate::theme::radius::XS,
        k,
        super::icon_key::Look::default(),
        move |s, tx| {
            if let Some(value) = s.edits.get(&key) {
                let _ = tx.copy_secret(value.text.clone(), std::time::Duration::from_secs(30));
                s.mark_copied(&copy_id);
                tx.wake_after(std::time::Duration::from_secs(2));
            }
        },
    );
    Some(
        row()
            .w_full()
            .flex_wrap()
            .items_start()
            .gaps(4.0, 8.0)
            .child(
                row()
                    .grow(0.001)
                    .flex_basis(112.0)
                    .min_w(0.0)
                    .min_h(28.0)
                    .center_y()
                    .child(
                        label
                            .font(font(k, 12.0, 500.0))
                            .color(k.c.text_muted)
                            .shrink()
                            .min_w(0.0),
                    ),
            )
            .child(
                row()
                    .grow(1.0)
                    .flex_basis(180.0)
                    .min_w(0.0)
                    .center_y()
                    .gap(8.0)
                    .child(
                        text(&value.text)
                            .secure()
                            .revealed(true)
                            .font(font(k, 14.0, 400.0))
                            .color(k.c.text_base)
                            .min_w(0.0)
                            .grow(1.0)
                            .wrap_anywhere(),
                    )
                    .child(copy),
            ),
    )
}

const ADD_TRIGGER: &str = "company-vault-add";
const FILTER_MENU: &str = "vault-category-menu";
const FILTER_TRIGGER: &str = "vault-categories";
pub(in crate::view) const BOT_MENU: &str = "vault-bot-menu";
const BOT_TRIGGER: &str = "vault-bot-picker";

fn bot_entries(answer: &Value) -> impl Iterator<Item = (&str, &Value)> {
    value_list(&answer["bots"])
        .iter()
        .filter_map(|bot| Some((bot.str_nonempty("id")?, bot)))
}

fn showing_bots(s: &State, team_page: bool) -> bool {
    (!team_page || s.hooks.session().is_team_admin(s)) && bot_scope_selected(s)
}

fn current_workspace(s: &State) -> Option<(bool, &Value)> {
    if personal_shown(s) {
        return Some((false, s.panel_cache.get(PERSONAL_PATH)?));
    }
    if team_shown(s) {
        let path = if showing_bots(s, true) {
            PATH
        } else {
            SHARED_PATH
        };
        return Some((true, s.panel_cache.get(path)?));
    }
    None
}

fn workspace_scope<'a>(s: &'a State, answer: &'a Value) -> Option<(Scope<'a>, &'a Value)> {
    let scope = Scope::current(s)?;
    let selected = if scope.bot().is_some() {
        selected_bot(s, answer)?
    } else {
        answer
    };
    Some((scope, selected))
}

pub fn active_menu(s: &State) -> Option<&'static str> {
    let (team_page, answer) = current_workspace(s)?;
    if s.edits.contains_key(BOT_MENU)
        && showing_bots(s, team_page)
        && selected_bot(s, answer).is_some()
    {
        return Some(BOT_MENU);
    }
    let (scope, _) = workspace_scope(s, answer)?;
    if Draft::read(s, scope).is_some() {
        return None;
    }
    if s.edits.contains_key(FILTER_MENU) {
        return Some(FILTER_MENU);
    }
    (s.edits.contains_key(ADD_MENU) && scope.can_manage(s)).then_some(ADD_MENU)
}

pub fn menu_trigger(menu: &str) -> Option<&'static str> {
    match menu {
        ADD_MENU => Some(ADD_TRIGGER),
        BOT_MENU => Some(BOT_TRIGGER),
        FILTER_MENU => Some(FILTER_TRIGGER),
        _ => None,
    }
}

pub fn close_menu(s: &mut State) {
    s.edits.remove(ADD_MENU);
    s.edits.remove(BOT_MENU);
    s.edits.remove(FILTER_MENU);
}

pub(crate) fn page_menu(s: &State) -> Option<crate::hooks::PageMenu> {
    let name = active_menu(s)?;
    Some(crate::hooks::PageMenu {
        name,
        titlebar: false,
        trigger: menu_trigger(name).map(str::to_owned),
        menu,
        close: close_menu,
    })
}

pub fn menu(s: &State, name: &str) -> Option<(crate::view::menu::Menu, &'static str)> {
    let (_, answer) = current_workspace(s)?;
    let disabled = s.busy || !s.ready;
    let menu = crate::view::menu::Menu::new(230.0);
    if name == FILTER_MENU {
        let (scope, selected) = workspace_scope(s, answer)?;
        let bot = scope.bot().is_some();
        let items = items(selected);
        let active = value(s, FILTER, "");
        let categories = std::iter::once(None).chain(
            Kind::all()
                .filter(|kind| {
                    (!bot && Kind::BASIC.contains(kind))
                        || (bot && *kind == Kind::Key)
                        || active == kind.id()
                        || items.iter().any(|i| i.kind == *kind)
                })
                .map(Some),
        );
        let menu = categories.fold(menu, |menu, category| {
            let id = category.map_or("", Kind::id);
            menu.item(
                format!("vault-category-{}", category.map_or("all", Kind::id)),
                category_label(category, &items),
                move |s| {
                    close_menu(s);
                    set_text(s, FILTER, id);
                },
            )
            .icon(category.map_or(&panels::icons::VAULT, Kind::glyph))
            .checked(active == id)
        });
        return Some((menu, "分类"));
    }
    if name == ADD_MENU {
        let (scope, _) = workspace_scope(s, answer)?;
        if !scope.can_manage(s) {
            return None;
        }
        let ssh = crate::capabilities::team_ssh_deployment(s) && matches!(scope, Scope::Bot(_));
        let menu = if ssh && let Scope::Bot(bot) = scope {
            let bot = bot.to_owned();
            menu.item("vault-new-ssh-key", tr("生成 SSH 密钥"), move |s| {
                close_menu(s);
                let scope = Scope::Bot(&bot);
                if scope.may_manage(s) {
                    scope.bind(s);
                    new_ssh_item(s, scope);
                }
            })
            .icon(&icons::VAULT_KEY_PLUS)
            .disabled(disabled)
        } else {
            menu
        };
        let bot = scope.bot().is_some();
        let scope = scope.owned();
        let base_kinds: &[Kind] = if bot { &[Kind::Key] } else { &Kind::BASIC };
        let templates: &[Template] = &[
            Template::Custom,
            Template::Imap,
            Template::Api,
            Template::OAuth,
            Template::Cloud,
            Template::Database,
            Template::Apple,
        ];
        let kinds = ssh
            .then_some(Kind::Ssh)
            .into_iter()
            .chain(base_kinds.iter().copied())
            .chain(
                templates
                    .iter()
                    .copied()
                    .filter(|t| !bot || *t != Template::Apple)
                    .map(Kind::Credential),
            );
        let menu = kinds.fold(menu, |menu, kind| {
            let menu = if matches!(kind, Kind::Credential(Template::Imap)) {
                menu.sep()
            } else {
                menu
            };
            let label = if kind == Kind::Credential(Template::Imap) {
                tr("邮箱")
            } else {
                tr(kind.label())
            };
            let scope = scope.clone();
            menu.item(format!("vault-new-{}", kind.id()), label, move |s| {
                close_menu(s);
                begin_item(s, scope.borrowed(), kind);
            })
            .icon(kind.glyph())
            .disabled(disabled)
        });
        return Some((menu, "添加"));
    }
    let selected = selected_bot(s, answer)?["id"].as_str()?;
    let menu = bot_entries(answer).fold(menu, |menu, (id, bot)| {
        let selected = id == selected;
        let id = id.to_owned();
        menu.item(
            format!("{BOT}-{id}"),
            bot["name"].as_str().unwrap_or("Bot"),
            move |s| {
                close_menu(s);
                if !selected && !s.busy {
                    reset_workspace(s);
                    set_text(s, BOT, &id);
                }
            },
        )
        .checked(selected)
        .disabled(disabled)
    });
    Some((menu, "选择 Bot"))
}

fn reset_workspace(s: &mut State) {
    close_form(s);
    close_menu(s);
    s.edits.remove(FILTER);
    s.edits.remove(SEARCH);
    s.error = None;
}

fn menu_button(k: &Kit, trigger: &'static str, menu: &'static str, button: theme::Button) -> El {
    button
        .on_press(move |s| {
            let open = s.edits.contains_key(menu);
            close_menu(s);
            if !open {
                set_text(s, menu, "on");
            }
        })
        .build(k)
        .key(trigger)
        .on_drawn_layout_tx(move |s: &mut State, rect, tx| {
            s.motion.record_anchor(trigger, rect);
            tx.live_only();
        })
}

fn item_line(s: &State, k: &Kit, item: &Item<'_>, scope: Scope<'_>) -> El {
    let id = item.id.to_owned();
    let kind = item.kind;
    let title = item.title.to_owned();
    let legacy = item.legacy;
    let ssh = item.ssh.cloned();
    let public_key = item.public_key.map(str::to_owned);
    let target = scope.owned();
    let enabled = scope.may_view(s) && s.ready && !s.busy;
    let lead = row()
        .size(28.0, 28.0)
        .center()
        .radius(theme::radius::XS)
        .fill(k.c.bg_accent.alpha(0.12))
        .child(rune::icon(kind.glyph(), 16.0).color(k.c.icon_base))
        .a11y_hidden();
    let label = item
        .subtitle
        .map(str::to_owned)
        .unwrap_or_else(|| tr(kind.label()));
    let open = move |s: &mut State| {
        open_item(
            s,
            target.borrowed(),
            Item {
                id: &id,
                kind,
                title: &title,
                subtitle: None,
                legacy,
                ssh: ssh.as_ref(),
                public_key: public_key.as_deref(),
            },
        );
    };
    crate::view::list_row(
        k,
        format!("vault-item-{}", item.id),
        lead,
        item.title,
        k.c.text_base,
        Some(label),
        Some(
            rune::icon(&icons::CHEVRON_RIGHT, 14.0)
                .color(k.c.icon_base)
                .a11y_hidden(),
        ),
    )
    .role("button")
    .label(item.title)
    .focusable(enabled)
    .disabled(!enabled)
    .focus_halo(k, theme::radius::MD)
    .px(10.0)
    .hover(theme::hover_fill(k))
    .on_press(open)
}

fn category_label(category: Option<Kind>, items: &[Item<'_>]) -> String {
    let count = items
        .iter()
        .filter(|item| category.is_none_or(|kind| item.kind == kind))
        .count();
    let label = category.map_or("全部", Kind::label);
    format!("{} {count}", tr(label))
}

fn list(s: &State, k: &Kit, scope: Scope<'_>, items: &[Item<'_>], left: Vec<El>) -> El {
    let active = value(s, FILTER, "");
    let shown = category_label(Kind::read(&active), items);
    // The categories ride at the search's end, quiet: searching and filtering are one thing.
    let accent = k.c.text_accent;
    let categories = menu_button(
        k,
        FILTER_TRIGGER,
        FILTER_MENU,
        theme::Button::new(shown.clone())
            .control_size(ControlSize::Small)
            .variant(ButtonVariant::Ghost)
            .label_with(move |style, ink| {
                row()
                    .gap(4.0)
                    .center_y()
                    .child(
                        text(shown.clone())
                            .font(style)
                            .color(ink)
                            .group_color(accent)
                            .max_lines(1),
                    )
                    .child(
                        rune::icon(&icons::CHEVRON_DOWN, 14.0)
                            .color(ink)
                            .group_color(accent)
                            .a11y_hidden(),
                    )
            }),
    )
    .expanded(s.edits.contains_key(FILTER_MENU));
    let search = s.edit(SEARCH);
    let action = scope.can_manage(s).then(|| {
        panels::primary_key(
            k,
            ADD_TRIGGER,
            "添加",
            &icons::PLUS,
            !scope.may_manage(s),
            |s| {
                let open = s.edits.contains_key(ADD_MENU);
                close_menu(s);
                if !open {
                    set_text(s, ADD_MENU, "on");
                }
            },
        )
        .expanded(s.edits.contains_key(ADD_MENU))
    });
    let field = TextInput::new(&search)
        .width(None)
        .label(tr("搜索保险箱"))
        .placeholder(tr("搜索保险箱"))
        .on_edit(|s: &mut State| s.edit_mut(SEARCH))
        .on_key(|s: &mut State, event, _| theme::escape_clears(s.edit_mut(SEARCH), event))
        .leading_icon(&crate::view::icons::SEARCH)
        .height(panels::TOOLBAR)
        .plain()
        .build(k);
    // Whose vault at the left, as the list's own title; the search and + at the right. Too narrow
    // for one line (a phone's sheet, a long Bot name), the search and + wrap under it.
    let toolbar = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .children(left)
        .child(
            row()
                .grow(1.0)
                .flex_basis(240.0)
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .justify_end()
                .child(
                    panels::search_width(
                        s,
                        panels::filter_well(k, field, search.focused, vec![categories]),
                    )
                    .key(SEARCH),
                )
                .children(action),
        );
    let query = search.text.trim().to_lowercase();
    let kind = Kind::read(&active);
    let matching: Vec<_> = items
        .iter()
        .filter(|item| {
            kind.is_none_or(|kind| item.kind == kind)
                && (query.is_empty()
                    || item.title.to_lowercase().contains(&query)
                    || tr(item.kind.label()).to_lowercase().contains(&query)
                    || item
                        .subtitle
                        .is_some_and(|subtitle| subtitle.to_lowercase().contains(&query)))
        })
        .map(|item| item_line(s, k, item, scope))
        .collect();
    let has_filter = !query.is_empty() || kind.is_some();
    col()
        .key("vault-list")
        .w_full()
        .gap(8.0)
        .instant_changes()
        .child(toolbar)
        .child(if matching.is_empty() {
            panels::list(
                k,
                vec![
                    row().w_full().h(96.0).center().px(12.0).child(
                        text(tr(if has_filter {
                            "没有匹配的项目"
                        } else {
                            "还没有保存任何项目"
                        }))
                        .font(font(k, 13.0, 400.0))
                        .color(k.c.text_muted)
                        .min_w(0.0)
                        .wrap_anywhere(),
                    ),
                ],
            )
            .key("vault-items")
        } else {
            panels::list(k, matching).key("vault-items")
        })
}

fn choose_shared(s: &mut State, team_page: bool) {
    if bot_scope_selected(s) {
        reset_workspace(s);
        s.edits.remove(SCOPE);
        if team_page {
            read(s);
        }
    }
}

fn choose_bots(s: &mut State, team_page: bool) {
    if !bot_scope_selected(s) {
        reset_workspace(s);
        set_text(s, SCOPE, "bots");
        if team_page {
            read(s);
        }
    }
}

/// Team vault's tabs, at the right of the title row as every company page's are. Only an admin
/// has a second one to switch to.
pub fn tools(s: &State, k: &Kit, iconic: bool) -> Option<El> {
    s.hooks
        .session()
        .is_team_admin(s)
        .then(|| scope_tabs(s, k, true, iconic))
}

pub(in crate::view) fn personal_tools(s: &State, k: &Kit, iconic: bool) -> El {
    scope_tabs(s, k, false, iconic)
}

fn scope_tabs(s: &State, k: &Kit, team_page: bool, iconic: bool) -> El {
    let bot_tab = showing_bots(s, team_page);
    let (short, full, glyph) = if team_page {
        ("共享", "全员共享", &panels::icons::USERS_GROUP)
    } else {
        ("个人", "个人保险箱", &icons::USER)
    };
    // Keep both targets in place while the selected face slides between them.
    let strip = "vault-scopes";
    let choices = [
        ("vault-scope-shared", short, full, glyph, false),
        (
            "vault-scope-bots",
            "Bot",
            if team_page {
                "团队 Bot 密钥"
            } else {
                "个人 Bot 密钥"
            },
            &panels::icons::BOT,
            true,
        ),
    ];
    tabs::choices(k, strip, "保险箱").children(choices.map(|(key, short, full, glyph, bots)| {
        tabs::scope(
            k,
            strip,
            key,
            (short, full),
            glyph,
            iconic,
            bots == bot_tab,
            s.busy,
            move |s| {
                if bots {
                    choose_bots(s, team_page)
                } else {
                    choose_shared(s, team_page)
                }
            },
        )
    }))
}

fn workspace(s: &State, k: &Kit, team_page: bool, answer: Option<&Value>) -> El {
    let bot_tab = showing_bots(s, team_page);
    let bot_picker = bot_tab
        .then(|| selected_bot(s, answer?))
        .flatten()
        .map(|bot| {
            let title = bot["name"].as_str().unwrap_or("Bot").to_owned();
            menu_button(
                k,
                BOT_TRIGGER,
                BOT_MENU,
                theme::Button::new(title.clone())
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Ghost)
                    .disabled(s.busy || !s.ready)
                    .label_with(move |style, ink| {
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(text(title).font(style).color(ink).truncate().max_w(170.0))
                            .child(
                                rune::icon(&icons::CHEVRON_DOWN, 14.0)
                                    .color(ink)
                                    .a11y_hidden(),
                            )
                    }),
            )
            .expanded(s.edits.contains_key(BOT_MENU))
        });
    // Whose vault leads the list's toolbar; while editing a single item in a form, hide it so the card top never shifts vertically.
    let mut left: Vec<El> = bot_picker.into_iter().collect();
    let body = if let Some(answer) = answer {
        if let Some((scope, selected)) = workspace_scope(s, answer) {
            let items = items(selected);
            if let Some(draft) = Draft::read(s, scope) {
                left.clear();
                form(s, k, scope, &items, draft)
            } else {
                list(s, k, scope, &items, std::mem::take(&mut left))
            }
        } else {
            muted(tr("还没有 Bot"), k)
        }
    } else if s.error.is_some() {
        row().w_full().child(panels::line_action(
            k,
            "vault-retry",
            "重试",
            !s.ready || s.busy,
            move |s| {
                s.error = None;
                if team_page {
                    read(s);
                } else {
                    s.dispatch(Action::ReadPanel(PERSONAL_PATH.into()));
                }
            },
        ))
    } else if !s.ready {
        crate::view::notice::caution(k, tr("后台尚未连接。"))
    } else {
        reading(s, k)
    };
    let bar = (!left.is_empty()).then(|| {
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .flex_wrap()
            .children(left)
    });
    col()
        .w_full()
        .gap(10.0)
        .transition(rune::Transition::none())
        .children(bar)
        .child(body)
}

pub fn page(s: &State, k: &Kit) -> El {
    let path = if showing_bots(s, true) {
        PATH
    } else {
        SHARED_PATH
    };
    workspace(s, k, true, s.panel_cache.get(path)).key("team-vault")
}

pub(in crate::view) fn personal_page(s: &State, k: &Kit) -> El {
    if !personal_available(s) {
        return rune::el();
    }
    workspace(s, k, false, s.panel_cache.get(PERSONAL_PATH)).key("personal-vault")
}

#[cfg(test)]
mod oss_tests {
    use super::*;

    #[test]
    fn vault_templates_have_unique_icons_and_preserve_their_fields() {
        let mut names = std::collections::BTreeSet::from([icons::VAULT_KEY_PLUS.name]);
        let mut shapes = std::collections::BTreeSet::from([icons::VAULT_KEY_PLUS.body]);
        let mut state = State::default();
        for kind in Kind::all() {
            assert!(names.insert(kind.glyph().name), "{kind:?}");
            assert!(shapes.insert(kind.glyph().body), "{kind:?}");
            assert_eq!(Kind::read(kind.id()), Some(kind));
            let Kind::Credential(t) = kind else { continue };
            new_item(&mut state, Scope::Personal, kind);
            assert!(template_error(&state, t, false).is_some());
            if t == Template::Custom {
                for (part, value) in [("name", "AppID"), ("value", "fixture")] {
                    let edit = state.edits.get_mut(&extra_key(0, part)).unwrap();
                    assert_eq!(edit.is_secure(), part == "value");
                    edit.text = value.into();
                }
            }
            for &(key, _) in t.fields() {
                let edit = state.edits.get_mut(&input_key(key)).unwrap();
                assert_eq!(edit.is_secure(), t.sensitive(key), "{key}");
                edit.text = match key {
                    "address" => "mail@example.invalid",
                    "base_url" => "https://api.example.invalid/v1",
                    "private_key" => {
                        "-----BEGIN PRIVATE KEY-----\nfixture\n-----END PRIVATE KEY-----"
                    }
                    "in_port" | "out_port" | "port" => "1234",
                    _ => "fixture",
                }
                .into();
            }
            assert!(template_error(&state, t, false).is_none());
            close_form(&mut state);
            assert!(!state.edits.keys().any(|key| key.starts_with(PRIVATE_FIELD)));
        }
        assert_eq!(
            Kind::for_item(&json!({"kind":"key","ssh":[]})),
            Some(Kind::Ssh)
        );
    }

    fn personal_editor() -> State {
        let mut s = State {
            fixture: true,
            ready: true,
            panel: Some(PERSONAL_PAGE.into()),
            ..State::default()
        };
        set_text(&mut s, "settings-mobile-reading", "1");
        s
    }

    struct TeamAdmin;
    impl crate::hooks::SessionHooks for TeamAdmin {
        fn is_team_admin(&self, _: &State) -> bool {
            true
        }
    }
    impl crate::hooks::ClientHooks for TeamAdmin {
        fn session(&self) -> &dyn crate::hooks::SessionHooks {
            self
        }
    }

    fn team_editor() -> State {
        let mut s = State {
            ready: true,
            boot: json!({"team": {"admin": true}}),
            hooks: std::sync::Arc::new(TeamAdmin),
            ..State::default()
        };
        stage::open(&mut s, stage::COMPANY);
        s.stage.page = PAGE;
        s
    }

    /// Opens a saved custom item and answers its read.
    fn open_custom(s: &mut State, scope: Scope<'_>, fields: Value) {
        let item = json!({"kind":"key","template":"custom","id":"sdk","title":"Sample",
            "fields":fields});
        open_item(s, scope, Item::read(&item).unwrap());
        let Some(Action::ReadVaultItem { path, ticket }) = s.actions.pop() else {
            panic!("expected a vault item read")
        };
        assert!(detail_answered(
            s,
            &path,
            &ticket,
            Ok(json!({"item": item}))
        ));
    }

    fn saved_body(s: &mut State) -> Value {
        let draft = Draft::read(s, Scope::Personal).unwrap();
        save(s, Scope::Personal, &draft);
        let Some(Action::Team {
            change: TeamChange::Put(body),
            ..
        }) = s.actions.pop()
        else {
            panic!("expected a vault item write")
        };
        body
    }

    #[test]
    fn failed_prefill_retries_without_revealing_or_writing_an_empty_item() {
        use crate::view::market::tests::tap;
        use rune::{Env, Runtime};

        let mut s = personal_editor();
        let item = json!({"kind":"key","template":"custom","id":"sdk","title":"Sample",
            "fields":{"clientId":"example"}});
        open_item(&mut s, Scope::Personal, Item::read(&item).unwrap());
        let Some(Action::ReadVaultItem { path, ticket }) = s.actions.pop() else {
            panic!()
        };
        let mut rt = Runtime::new(
            s,
            |s, _| {
                form(
                    s,
                    &crate::theme::kit(false),
                    Scope::Personal,
                    &[],
                    Draft::read(s, Scope::Personal).unwrap(),
                )
            },
            (360.0, 640.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("company-reading").is_some());
        for failure in [
            None,
            Some(Err("offline".into())),
            Some(Ok(
                json!({"item":{"id":"sdk","kind":"key","template":"custom"}}),
            )),
            Some(Ok(
                json!({"item":{"id":"sdk","kind":"key","template":"custom","fields":{}}}),
            )),
        ] {
            rt.update(|s, tx| {
                let current = s.edits[PREFILL_TICKET].text.clone();
                if let Some(result) = failure {
                    assert!(detail_answered(s, &path, &current, result));
                } else {
                    // A fixture sends a dropped command through the real offline rollback.
                    s.dispatch(Action::ReadVaultItem {
                        path: path.clone(),
                        ticket: current,
                    });
                    crate::controller::poll(s, 0., tx);
                }
                let draft = Draft::read(s, Scope::Personal).unwrap();
                save(s, Scope::Personal, &draft);
                assert!(s.actions.is_empty());
            });
            rt.frame(0.0);
            assert!(rt.find("vault-read-error").is_some());
            assert!(rt.find("company-vault-save").is_none());
            assert!(rt.find("vault-view").is_none());
            tap(&mut rt, "vault-retry");
            rt.update(|s, _| {
                let Some(Action::ReadVaultItem {
                    path: target,
                    ticket: fresh,
                }) = s.actions.pop()
                else {
                    panic!()
                };
                assert_eq!(target, path);
                assert_ne!(fresh, ticket);
                assert!(!detail_answered(
                    s,
                    &path,
                    &ticket,
                    Ok(json!({"item":item}))
                ));
                assert_eq!(fresh, s.edits[PREFILL_TICKET].text);
            });
        }
        rt.update(|s, _| {
            let current = s.edits[PREFILL_TICKET].text.clone();
            assert!(detail_answered(
                s,
                &path,
                &current,
                Ok(json!({"item":item}))
            ));
            assert!(!s.edits.contains_key(VIEWED));
            assert!(!s.edits.contains_key(VIEW_TICKET));
            assert_eq!(extra_rows(s).count(), 1);
            s.edit_mut(&extra_key(0, "value")).text.clear();
        });
        rt.frame(0.0);
        assert!(rt.find("company-vault-save").is_some());
        assert!(rt.find("vault-retry").is_none());
        fn retains_value(node: &rune::rune_json::Value) -> bool {
            node["placeholder"] == tr("留空保留原值").as_str()
                || node["children"]
                    .as_array()
                    .is_some_and(|children| children.iter().any(retains_value))
        }
        assert!(retains_value(&rt.accessibility_json()));
    }

    #[test]
    fn vault_field_pairs_wrap_by_available_width_and_align_at_control_height() {
        use rune::{Env, Runtime};
        // Wide enough to pair, in steps past where either label moves above its control.
        for width in [256., 320., 480., 520., 560., 608., 640., 700.] {
            let mut s = personal_editor();
            new_item(&mut s, Scope::Personal, Kind::Credential(Template::Custom));
            set_extra(&mut s, 0, "productCode", "fixture");
            let mut rt = Runtime::new(
                s,
                |s, _| extra_fields(s, &crate::theme::kit(false), false, true, |_| {}),
                (width, 400.0),
                Env::new(false, 1.0),
            );
            rt.frame(0.0);
            let all = rt.elements();
            let rect = |key: &str| {
                all.iter()
                    .find(|el| el.key.as_deref() == Some(key))
                    .unwrap()
                    .rect
            };
            let name = rect(&format!("field-{}", extra_key(0, "name")));
            let secret = rect(&extra_key(0, "value"));
            let remove = rect("vault-extra-remove-0");
            for [x, _, w, h] in [name, secret, remove] {
                assert_eq!(h, 32.);
                assert!(x >= 0. && x + w <= width + 0.5);
            }
            assert!((secret[1] - remove[1]).abs() < 0.5);
            if width < 400. {
                assert!(
                    name[0] + name[2] >= width - 1. && secret[1] >= name[1] + name[3],
                    "{width} {name:?} {secret:?}"
                );
            } else {
                assert!((name[1] - secret[1]).abs() < 0.5);
            }
        }
    }

    #[test]
    fn custom_items_reveal_saved_fields_and_patch_only_changed_values() {
        let mut s = personal_editor();
        let item = json!({"kind":"key","template":"custom","id":"sdk","title":"Fixture API",
            "fields":{"openid":"open", "AppID":"123", "AppKey":"fixture"}});
        open_item(&mut s, Scope::Personal, Item::read(&item).unwrap());
        let Some(Action::ReadVaultItem { path, ticket }) = s.actions.pop() else {
            panic!()
        };
        let response = json!({"item": item});
        assert!(detail_answered(
            &mut s,
            &path,
            &ticket,
            Ok(response.clone())
        ));
        assert_eq!(extra_rows(&s).count(), 3);
        assert!(extra_changes(&s, Template::Custom).unwrap().is_empty());
        let index = |field| {
            extra_rows(&s)
                .find(|&i| s.edits[&extra_key(i, "name")].text == field)
                .unwrap()
        };
        let app = index("AppKey");
        let open = index("openid");
        assert!(!s.edits[&extra_key(app, "name")].is_secure());
        assert!(s.edits[&extra_key(app, "value")].is_secure());
        assert!(s.edits[&extra_key(app, "saved-value")].is_secure());
        s.edit_mut(&extra_key(app, "value")).text = "new".into();
        set_text(&mut s, VIEW_TICKET, "view");
        assert!(detail_answered(&mut s, &path, "view", Ok(response)));
        assert_eq!(s.edits[&format!("{VIEW_FIELD}extra-{app}")].text, "fixture");
        hide_details(&mut s);
        assert_eq!(saved_body(&mut s)["fields"], json!({"AppKey":"new"}));
        s.edit_mut(&extra_key(open, "value")).text.clear();
        assert_eq!(saved_body(&mut s)["fields"], json!({"AppKey":"new"}));
        s.edits.remove(&extra_key(open, "name"));
        s.edits.remove(&extra_key(open, "value"));
        assert_eq!(
            saved_body(&mut s)["fields"],
            json!({"AppKey":"new", "openid":""})
        );
        close_form(&mut s);
        assert!(
            !s.edits
                .keys()
                .any(|key| key.starts_with(PRIVATE_FIELD) || key.starts_with(VIEW_FIELD))
        );
    }

    #[test]
    fn a_removed_fields_secret_never_moves_to_a_new_field() {
        use crate::view::market::tests::tap;
        use rune::{Env, Runtime};

        for (mut s, scope) in [
            (team_editor(), Scope::Shared),
            (personal_editor(), Scope::Personal),
        ] {
            s.fixture = true;
            // The page reads the scope back from the list it shows.
            s.panel_cache
                .insert(SHARED_PATH.into(), json!({"items":[]}));
            open_custom(
                &mut s,
                scope,
                json!({"a_token":"fixture-a","b_token":"fixture-b"}),
            );
            let mut rt = Runtime::new(
                s,
                |s, _| {
                    let scope = Scope::current(s).unwrap();
                    form(
                        s,
                        &crate::theme::kit(false),
                        scope,
                        &[],
                        Draft::read(s, scope).unwrap(),
                    )
                },
                (700.0, 900.0),
                Env::new(false, 1.0),
            );
            if scope == Scope::Shared {
                tap(&mut rt, "vault-edit-shared");
            }
            assert_eq!(rt.state.edits[&extra_key(0, "saved-name")].text, "a_token");
            tap(&mut rt, "vault-extra-remove-0");
            tap(&mut rt, "vault-add-field");
            // The new field takes the removed one's row.
            rt.update(|s, _| s.edit_mut(&extra_key(0, "name")).text = "region".into());
            rt.frame(0.0);
            tap(&mut rt, "company-vault-save");
            assert!(rt.state.actions.is_empty(), "Save asks for the value");
            rt.update(|s, _| s.edit_mut(&extra_key(0, "value")).text = "eu".into());
            rt.frame(0.0);
            tap(&mut rt, "company-vault-save");
            let Some(Action::Team {
                change: TeamChange::Put(body),
                ..
            }) = rt.state.actions.pop()
            else {
                panic!("expected a vault item write")
            };
            assert_eq!(body["fields"], json!({"a_token":"", "region":"eu"}));
        }
    }

    #[test]
    fn spaces_typed_over_a_saved_field_keep_its_value() {
        let mut s = personal_editor();
        open_custom(
            &mut s,
            Scope::Personal,
            json!({"a_token":"fixture-a","b_token":"fixture-b"}),
        );
        s.edit_mut(&extra_key(0, "value")).text = " ".into();
        s.edit_mut(&extra_key(1, "value")).text = "new".into();
        assert!(extra_blank(&s).is_none());
        assert_eq!(saved_body(&mut s)["fields"], json!({"b_token":"new"}));
    }

    #[test]
    fn adding_fields_preserves_the_scalar_and_respects_template_names_and_limits() {
        let mut s = personal_editor();
        new_item(&mut s, Scope::Personal, Kind::Key);
        set_text(&mut s, NAME, "Key");
        s.edit_mut(SECRET).text = "fixture".into();
        add_extra(&mut s);
        let name = extra_key(0, "name");
        let val = extra_key(0, "value");
        s.edit_mut(&name).text = "AppID".into();
        assert!(extra_changes(&s, Template::Custom).is_err());
        s.edit_mut(&val).text = "id".into();
        let body = saved_body(&mut s);
        assert_eq!(body["template"], "custom");
        assert_eq!(body["fields"], json!({"value":"fixture","AppID":"id"}));
        set_text(&mut s, EXISTING, "1");
        s.edit_mut(SECRET).text.clear();
        assert_eq!(saved_body(&mut s)["fields"], json!({"AppID":"id"}));
        s.edit_mut(&name).text = "VaLuE".into();
        assert!(extra_changes(&s, Template::Custom).is_err());
        for _ in 0..MAX_EXTRA_FIELDS {
            add_extra(&mut s);
        }
        assert_eq!(extra_rows(&s).count(), MAX_EXTRA_FIELDS - 1);

        new_item(&mut s, Scope::Personal, Kind::Credential(Template::Token));
        set_text(&mut s, NAME, "Token");
        s.edit_mut(&input_key("api_token")).text = "test".into();
        add_extra(&mut s);
        s.edit_mut(&val).text = "id".into();
        for invalid in ["API_TOKEN", "private_key", "bad/name"] {
            s.edit_mut(&name).text = invalid.into();
            assert!(template_error(&s, Template::Token, false).is_some());
        }
        s.edit_mut(&name).text = "AppID".into();
        assert_eq!(
            saved_body(&mut s)["fields"],
            json!({"api_token":"test","AppID":"id"})
        );
        add_extra(&mut s);
        s.edit_mut(&extra_key(1, "name")).text = "appid".into();
        s.edit_mut(&extra_key(1, "value")).text = "other".into();
        assert!(template_error(&s, Template::Token, false).is_some());
    }

    #[test]
    fn vault_card_can_add_and_remove_fields_without_clearing_the_first_row() {
        use crate::view::market::tests::tap;
        use rune::{Env, Runtime};

        let mut s = personal_editor();
        new_item(&mut s, Scope::Personal, Kind::Credential(Template::Custom));
        s.edit_mut(&extra_key(0, "name")).text = "openId".into();
        s.edit_mut(&extra_key(0, "value")).text = "fixture".into();
        let mut rt = Runtime::new(
            s,
            |s, _| {
                form(
                    s,
                    &crate::theme::kit(false),
                    Scope::Personal,
                    &[],
                    Draft::read(s, Scope::Personal).unwrap(),
                )
            },
            (360.0, 640.0),
            Env::new(false, 1.0),
        );
        tap(&mut rt, "vault-add-field");
        rt.update(|s, _| {
            s.edit_mut(&extra_key(1, "name")).text = "appKey".into();
            s.edit_mut(&extra_key(1, "value")).text = "second-fixture".into();
        });
        rt.frame(0.0);
        let elements = rt.elements();
        for (i, expected) in ["openId", "appKey"].into_iter().enumerate() {
            assert!(!rt.state.edits[&extra_key(i, "name")].is_secure());
            assert!(rt.state.edits[&extra_key(i, "value")].is_secure());
            assert!(
                elements
                    .iter()
                    .any(|el| el.text.as_deref() == Some(expected)),
                "{expected}"
            );
        }
        assert!(elements.iter().all(|el| {
            el.text
                .as_deref()
                .is_none_or(|text| !text.contains("fixture"))
        }));
        tap(&mut rt, "vault-extra-remove-1");
        assert_eq!(extra_rows(&rt.state).count(), 1);
        assert_eq!(rt.state.edits[&extra_key(0, "value")].text, "fixture");
    }

    #[test]
    fn enter_respects_hidden_save() {
        use crate::view::market::tests::tap;
        use rune::{Env, Key, KeyEvent, Mods, Runtime};

        let mut s = personal_editor();
        open_custom(&mut s, Scope::Personal, json!({"region":"fixture"}));
        set_text(&mut s, VIEWED, "1");
        let mut rt = Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                let draft = Draft::read(s, Scope::Personal).unwrap();
                form(s, &k, Scope::Personal, &[], draft)
            },
            (360.0, 640.0),
            Env::new(false, 1.0),
        );
        let submit = |rt: &mut Runtime<State>| {
            tap(rt, &format!("field-{NAME}"));
            rt.key(KeyEvent {
                key: Key::Enter,
                mods: Mods::default(),
            });
            rt.frame(0.0);
        };
        submit(&mut rt);
        assert!(rt.state.actions.is_empty());
        assert!(rt.find("company-vault-save").is_none());

        tap(&mut rt, "vault-view");
        assert!(rt.find("company-vault-save").is_some());
        rt.update(|s, _| set_text(s, &extra_key(0, "name"), "a/b"));
        submit(&mut rt);
        let key = extra_key(0, "name");
        assert!(crate::view::field::marked(
            &rt.state,
            &key,
            &rt.state.edits[&key]
        ));
        assert!(rt.state.actions.is_empty());

        rt.update(|s, _| set_text(s, &key, "region"));
        submit(&mut rt);
        assert!(matches!(
            rt.state.actions.pop(),
            Some(Action::Team {
                change: TeamChange::Put(_),
                ..
            })
        ));
    }

    #[test]
    fn saving_goes_to_the_added_field_that_is_wrong() {
        use crate::view::market::tests::tap;
        use rune::{Env, Runtime};

        let template = Template::Database;
        // Named twice, and named with what no name may hold.
        for (first, second) in [("region", "region"), ("region", "a/b")] {
            let mut s = personal_editor();
            new_item(&mut s, Scope::Personal, Kind::Credential(template));
            set_text(&mut s, NAME, "Orders");
            for &(key, _) in template.fields() {
                let value = if key == "port" { "5432" } else { "fixture" };
                s.edit_mut(&input_key(key)).text = value.into();
            }
            set_extra(&mut s, 0, first, "fixture");
            set_extra(&mut s, 1, second, "fixture");
            let mut rt = Runtime::new(
                s,
                |s, _| {
                    let k = crate::theme::kit(false);
                    let draft = Draft::read(s, Scope::Personal).unwrap();
                    form(s, &k, Scope::Personal, &[], draft)
                },
                (360.0, 1200.0),
                Env::new(false, 1.0),
            );
            tap(&mut rt, "company-vault-save");
            let marked: Vec<_> = rt
                .state
                .edits
                .iter()
                .filter(|(key, edit)| crate::view::field::marked(&rt.state, key, edit))
                .map(|(key, _)| key.clone())
                .collect();
            assert_eq!(marked, [extra_key(1, "name")], "{second}");
        }
    }

    #[test]
    fn the_key_field_keeps_its_words_as_far_from_the_left_edge_as_the_right() {
        use rune::{Env, Runtime};

        let mut rt = Runtime::new(
            State::default(),
            |s, _| {
                let k = crate::theme::kit(false);
                key_input(s, &k, "vault-key", "密钥", "安全输入", false, |_, _| {})
            },
            (400.0, 120.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let well = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("vault-key"))
            .unwrap();
        assert_eq!(well.inset[0], well.inset[2], "{:?}", well.inset);
    }

    #[test]
    fn personal_vault_menus_open_and_close_via_the_page_menu_hook() {
        let mut s = State {
            ready: true,
            panel: Some(PERSONAL_PAGE.into()),
            ..State::default()
        };
        s.panel_cache.insert(
            PERSONAL_PATH.into(),
            json!({"items": [], "bots": [{"id": "main", "name": "Main", "items": []}]}),
        );
        set_text(&mut s, "settings-mobile-reading", "1");
        set_text(&mut s, ADD_MENU, "1");
        let menu = s.hooks.navigation().page_menu(&s).unwrap();
        assert_eq!(menu.name, ADD_MENU);
        assert!((menu.menu)(&s, menu.name).is_some());
        assert!(menu.trigger.is_some());
        (menu.close)(&mut s);
        assert!(s.hooks.navigation().page_menu(&s).is_none());
    }

    #[test]
    fn personal_vault_stays_active_without_mobile_reading_and_escapes_in_order() {
        let mut s = State {
            ready: true,
            panel: Some(PERSONAL_PAGE.into()),
            ..State::default()
        };
        s.panel_cache.insert(
            PERSONAL_PATH.into(),
            json!({"items": [], "bots": [{"id": "main", "name": "Main", "items": []}]}),
        );
        // Simulate narrow-to-wide resize where settings-mobile-reading was cleared.
        assert!(personal_shown(&s));
        assert!(Scope::current(&s) == Some(Scope::Personal));

        new_item(&mut s, Scope::Personal, Kind::Key);
        set_text(&mut s, FILTER_MENU, "1");
        set_text(&mut s, DELETE, "1");
        set_text(&mut s, VIEWED, "1");
        // First Escape closes menus, keeping form/delete/details intact.
        assert!(dismiss_personal_form(&mut s));
        assert!(!s.edits.contains_key(FILTER_MENU));
        assert!(s.edits.contains_key(DELETE));
        assert!(s.edits.contains_key(VIEWED));
        assert!(s.edits.contains_key(EDIT));
        // Second Escape disarms delete confirmation.
        assert!(dismiss_personal_form(&mut s));
        assert!(!s.edits.contains_key(DELETE));
        assert!(s.edits.contains_key(VIEWED));
        // Third Escape hides revealed details.
        assert!(dismiss_personal_form(&mut s));
        assert!(!s.edits.contains_key(VIEWED));
        assert!(s.edits.contains_key(EDIT));
        // Fourth Escape closes the editor form.
        assert!(dismiss_personal_form(&mut s));
        assert!(!s.edits.contains_key(EDIT));
        assert!(!dismiss_personal_form(&mut s));
    }

    #[test]
    fn existing_custom_fields_stay_blank_and_non_secret_metadata_is_visible() {
        let mut s = personal_editor();
        let item = json!({"kind":"key","template":"custom","id":"sdk","title":"Sample",
            "fields":{"apiKey":"old-secret"}});
        open_item(&mut s, Scope::Personal, Item::read(&item).unwrap());
        let Some(Action::ReadVaultItem { path, ticket }) = s.actions.pop() else {
            panic!()
        };
        assert!(detail_answered(
            &mut s,
            &path,
            &ticket,
            Ok(json!({"item": item}))
        ));
        // Value input must start blank so pasting a rotated secret replaces instead of appending.
        assert!(s.edits[&extra_key(0, "value")].text.is_empty());
        assert_eq!(s.edits[&extra_key(0, "saved-value")].text, "old-secret");
        // Renaming without typing a new secret keeps the saved value.
        s.edit_mut(&extra_key(0, "name")).text = "rotatedKey".into();
        assert_eq!(
            saved_body(&mut s)["fields"],
            json!({"apiKey": "", "rotatedKey": "old-secret"})
        );

        // Non-secret fields on Login/Card/Contact are not masked as secrets.
        assert!(!Kind::Login.sensitive("username"));
        assert!(!Kind::Login.sensitive("website"));
        assert!(Kind::Login.sensitive("value"));
        assert!(!Kind::Card.sensitive("holder"));
        assert!(!Kind::Card.sensitive("expiry"));
        assert!(Kind::Card.sensitive("value"));
        assert!(!Kind::Contact.sensitive("email"));
        assert!(!Kind::Contact.sensitive("phone"));
    }

    #[test]
    fn ssh_test_result_ignores_removed_row_and_delete_waits_for_server_ok() {
        let mut s = team_editor();
        set_text(&mut s, SCOPE, "bots");
        // Simulate an in-flight SSH test whose row 0 was removed before the reply arrives.
        set_text(
            &mut s,
            SSH_PENDING,
            &json!([0, {"host": "example.test"}]).to_string(),
        );
        assert!(answered(&mut s, SSH_TEST_RESULT, Ok(json!({}))));
        assert!(!s.edits.contains_key(&ssh_field(0, "tested")));

        // An existing row still records its tested state.
        set_text(&mut s, &ssh_field(1, "name"), "prod");
        set_text(
            &mut s,
            SSH_PENDING,
            &json!([1, {"host": "prod.test"}]).to_string(),
        );
        assert!(answered(&mut s, SSH_TEST_RESULT, Ok(json!({}))));
        assert!(s.edits.contains_key(&ssh_field(1, "tested")));

        // Editing a field disarms pending delete confirmation.
        let mut p = personal_editor();
        let draft_item = json!({"kind":"key","id":"k1","title":"Key"});
        open_item(&mut p, Scope::Personal, Item::read(&draft_item).unwrap());
        set_text(&mut p, DELETE, "1");
        let _ = vault_edit(&mut p, NAME, "");
        assert!(!p.edits.contains_key(DELETE));
    }

    #[test]
    fn team_bot_vault_ssh_requires_a_full_host_key_in_the_manual_form() {
        use crate::view::market::tests::tap;
        use rune::{Env, Runtime};

        let mut s = team_editor();
        s.fixture = true;
        s.developer = false;
        s.bots = vec![json!({"id": "bot-a", "name": "Ops", "team": {"role": "admin"}})];
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let public_line = |kind: &str, fields: &[&[u8]]| {
            let mut bytes = Vec::new();
            for field in std::iter::once(kind.as_bytes()).chain(fields.iter().copied()) {
                bytes.extend_from_slice(&(field.len() as u32).to_be_bytes());
                bytes.extend_from_slice(field);
            }
            format!("{kind} {}", STANDARD.encode(bytes))
        };
        let wire_key = public_line("ssh-ed25519", &[&[1; 32]]);
        let sha_fp = format!("SHA256:{}", "A".repeat(43));
        assert!(valid_ssh_host_key(&wire_key));
        assert!(!valid_ssh_host_key(&sha_fp));
        assert!(!valid_ssh_host_key(&format!("{sha_fp}=")));
        assert!(valid_ssh_host_key(&public_line(
            "ecdsa-sha2-nistp256",
            &[b"nistp256", &[4; 65]]
        )));
        assert!(valid_ssh_host_key(&public_line(
            "ssh-rsa",
            &[&[1, 0, 1], &[1; 256]]
        )));
        assert!(!valid_ssh_host_key(&public_line("ssh-ed25519", &[&[1; 8]])));
        assert!(!valid_ssh_host_key(&wire_key.replacen(
            "ssh-ed25519",
            "ssh-rsa",
            1
        )));
        assert!(!valid_ssh_host_key("not-a-valid-host-key"));
        assert!(!valid_ssh_host_key("SHA256:too-short"));
        assert!(!valid_ssh_host_key("ssh-ed25519"));

        s.panel_cache.insert(
            PATH.into(),
            json!({
                "bots": [{
                    "id": "bot-a",
                    "name": "Ops",
                    "items": [{
                        "id": "k-ssh",
                        "kind": "key",
                        "title": "DEPLOY_KEY",
                        "public_key": wire_key,
                        "ssh_authorizations": {"prod": ["bot-a"]},
                        "ssh": [{
                            "name": "prod",
                            "target": {
                                "host": "prod.example.invalid",
                                "port": 22,
                                "user": "deploy",
                                "host_key": wire_key
                            }
                        }]
                    }]
                }]
            }),
        );
        set_text(&mut s, SCOPE, "bots");
        set_text(&mut s, BOT, "bot-a");
        set_text(&mut s, ADD_MENU, "1");
        let mut menu_rt = Runtime::new(
            s,
            |s, _| {
                menu(s, ADD_MENU)
                    .expect("team bot vault add menu")
                    .0
                    .build(&crate::theme::kit(false))
            },
            (280.0, 480.0),
            Env::new(false, 1.0),
        );
        menu_rt.frame(0.0);
        assert!(menu_rt.find("vault-new-ssh-key").is_some());
        assert!(menu_rt.find("vault-new-ssh").is_some());
        s = menu_rt.state;
        close_menu(&mut s);

        open_ssh_form(&mut s, "bot-a");
        assert!(s.edits.contains_key(SSH_GENERATE));
        close_form(&mut s);

        let saved_item = s.panel_cache[PATH]["bots"][0]["items"][0].clone();
        open_item(
            &mut s,
            Scope::Bot("bot-a"),
            Item::read(&saved_item).unwrap(),
        );
        let mut rt = Runtime::new(
            s,
            |s, _| {
                let scope = Scope::current(s).unwrap();
                form(
                    s,
                    &crate::theme::kit(false),
                    scope,
                    &[],
                    Draft::read(s, scope).unwrap(),
                )
            },
            (700.0, 960.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("vault-ssh-settings").is_some());
        assert!(
            rt.find("vault-ssh-authorizations").is_none(),
            "vault SSH editor must not render the redundant authorized-bots block"
        );

        // Invalid host_key blocks save and displays validation hint directly under host_key (above shell switch).
        rt.update(|s, _| {
            s.actions.clear();
            set_text(s, &ssh_field(0, "host_key"), "bad-host-key");
        });
        rt.frame(0.0);
        let (_, hint_y) = rt
            .find("vault-ssh-validation-hint")
            .expect("host_key validation hint");
        let (_, shell_y) = rt.find("vault-ssh-shell").expect("ssh shell switch");
        let (_, host_key_y) = rt
            .find(&format!("field-{}", ssh_field(0, "host_key")))
            .expect("host_key input");
        assert!(
            hint_y > host_key_y && hint_y < shell_y,
            "validation hint must sit directly under host_key input and above switch rows: host_key_y={host_key_y}, hint_y={hint_y}, shell_y={shell_y}"
        );
        tap(&mut rt, "company-vault-save");
        assert!(rt.state.actions.is_empty());

        // A fingerprint cannot stand in for the public key on the manual save route.
        // Switching rows hides the other row's error until Save focuses it again.
        rt.update(|s, _| {
            set_text(s, &ssh_field(0, "host_key"), &sha_fp);
            add_ssh_target(s);
        });
        rt.frame(0.0);
        assert!(rt.find("vault-ssh-validation-hint").is_none());
        rt.update(|s, _| set_text(s, &ssh_field(1, "port"), "0"));
        rt.frame(0.0);
        assert!(rt.find("vault-ssh-validation-hint").is_some());
        tap(&mut rt, "company-vault-save");
        assert!(rt.state.actions.is_empty());
        assert_eq!(value(&rt.state, SSH_ACTIVE, ""), "0");
        assert!(rt.find("vault-ssh-validation-hint").is_some());

        let changed = format!("{wire_key} example");
        rt.update(|s, _| {
            s.edits.remove(&ssh_field(1, "name"));
            s.edits.remove(&ssh_field(1, "port"));
            set_text(s, &ssh_field(0, "host_key"), &changed);
        });
        rt.frame(0.0);
        assert!(rt.find("vault-ssh-validation-hint").is_none());
        tap(&mut rt, "company-vault-save");
        let Some(Action::Team {
            change: TeamChange::Put(body),
            ..
        }) = rt.state.actions.pop()
        else {
            panic!("expected SSH vault item save with the full host key");
        };
        assert_eq!(body["ssh"][0]["target"]["host_key"], changed);
    }
}
