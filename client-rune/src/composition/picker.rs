//! Exact ComposerMentions trigger, ordering, filtering and replacement rules.
use super::*;
use crate::model::JsonExt;
use regex::Regex;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub start: usize,
    pub end: usize,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trigger {
    pub scope: Scope,
    /// Native editor indices are UTF-8 byte offsets. Never pass UTF-16 DOM offsets.
    pub start: usize,
    pub end: usize,
    pub marker: char,
    pub query: String,
    pub typed_query: String,
}
impl Trigger {
    pub fn identity(&self) -> String {
        format!("{}:{}:{}", self.scope.key(), self.start, self.typed_query)
    }
}

pub fn trigger(draft: &str, selection: Option<Selection>, scope: &Scope) -> Option<Trigger> {
    let selection = selection.unwrap_or(Selection {
        start: draft.len(),
        end: draft.len(),
    });
    if selection.start != selection.end || !draft.is_char_boundary(selection.end) {
        return None;
    }
    // JS \s differs from Rust's Unicode White_Space (notably FEFF and 0085).
    static CALLED: OnceLock<Regex> = OnceLock::new();
    let called=CALLED.get_or_init(||Regex::new(r"(?:^|[\t\n\x0B\x0C\r \u{00A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}\p{Script=Han},:;\[(<，。！？；：、（【「『])[@＠]([^\t\n\x0B\x0C\r \u{00A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}@＠]*)$").expect("web mention regex"));
    let query = called.captures(&draft[..selection.end])?.get(1)?;
    let (start, marker) = draft[..query.start()].char_indices().next_back()?;
    Some(Trigger {
        scope: scope.clone(),
        start,
        end: selection.end,
        marker,
        query: query.as_str().to_lowercase(),
        typed_query: query.as_str().into(),
    })
}

#[derive(Default)]
pub struct Picker {
    scope: Option<Scope>,
    last_trigger: Option<String>,
    dismissed: Option<String>,
    requested: Option<(Scope, String)>,
    pub folder: Option<String>,
    pub space: Option<String>,
    pub active: usize,
}
impl Picker {
    pub fn is_requested(&self, scope: &Scope, path: &str) -> bool {
        self.requested
            .as_ref()
            .is_some_and(|(req_scope, req_path)| req_scope == scope && req_path == path)
    }

    pub fn set_requested(&mut self, scope: Scope, path: String) {
        self.requested = Some((scope, path));
    }

    pub fn clear_requested(&mut self) {
        self.requested = None;
    }

    pub fn current(&self, draft: &str, selection: Selection, scope: &Scope) -> Option<Trigger> {
        let called = trigger(draft, Some(selection), scope)?;
        (self.scope.as_ref() != Some(scope) || self.dismissed.as_ref() != Some(&called.identity()))
            .then_some(called)
    }

    pub fn observe(
        &mut self,
        draft: &str,
        selection: Option<Selection>,
        scope: &Scope,
        enabled: bool,
    ) -> Option<Trigger> {
        if self.scope.as_ref() != Some(scope) {
            self.scope = Some(scope.clone());
            self.dismissed = None;
            self.requested = None;
            self.folder = None;
            self.space = None;
            self.active = 0;
            self.last_trigger = None;
        }
        let Some(trigger) = trigger(draft, selection, scope) else {
            self.dismissed = None;
            self.requested = None;
            self.folder = None;
            self.space = None;
            self.last_trigger = None;
            self.active = 0;
            return None;
        };
        let identity = trigger.identity();
        if self.last_trigger.as_ref() != Some(&identity) {
            self.active = 0;
            self.last_trigger = Some(identity.clone());
        }
        (enabled && self.dismissed.as_ref() != Some(&identity)).then_some(trigger)
    }
    pub fn dismiss(&mut self, trigger: &Trigger) {
        self.dismissed = Some(trigger.identity());
        self.folder = None;
        self.space = None;
    }
    pub fn move_active(&mut self, down: bool, rows: usize) {
        if rows == 0 {
            self.active = 0;
        } else {
            self.active = (self.active.min(rows - 1) + if down { 1 } else { rows - 1 }) % rows;
        }
    }
    pub fn open_folder(&mut self, path: String) {
        self.folder = Some(path);
        self.space = None;
        self.active = 0;
    }
    pub fn open_space(&mut self, path: String) {
        self.space = Some(path);
        self.folder = None;
        self.active = 0;
    }
}

pub struct MentionContext<'a> {
    pub scope: &'a Scope,
    pub bot: &'a Value,
    /// Bot candidates in display order for a room. Membership is checked against the room.
    pub people: Option<&'a [Value]>,
    pub providers: &'a [Value],
    pub vendors: &'a [Value],
    pub company_models: bool,
    pub connectors: &'a [Value],
    pub islands: &'a [Value],
    pub mentions: Option<&'a Mentions>,
    /// The caller follows Composer: ready, no uploads, fewer than ten drafts, not demo.
    pub files_enabled: bool,
}
#[derive(Clone, Debug)]
pub struct WorkspaceListing {
    pub scope: Scope,
    pub path: String,
    pub entries: Vec<Value>,
    pub error: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChoiceKind {
    WorkspaceRoot,
    ParentFolder {
        path: String,
    },
    Folder {
        path: String,
    },
    File {
        path: String,
        size: u64,
    },
    SpaceFolder {
        path: String,
    },
    SpaceItem {
        path: String,
        name: String,
        folder: bool,
    },
    Person {
        id: String,
        name: String,
    },
    Model(ModelMention),
    Plugin {
        id: String,
    },
    Widget(WidgetMention),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub id: String,
    pub title: String,
    pub source: String,
    pub kind: ChoiceKind,
}
fn t(value: &str) -> String {
    genmubot_client_core::i18n::t(value, &[])
}
fn matches(query: &str, labels: &[&str]) -> bool {
    query.is_empty()
        || labels
            .iter()
            .any(|label| label.to_lowercase().contains(query))
}
fn strings(value: &Value) -> impl Iterator<Item = &str> {
    value.as_list().iter().filter_map(Value::as_str)
}
fn source<'a>(context: &'a MentionContext<'_>) -> Option<&'a Value> {
    if let Some(vendor) = context.bot["vendor"].as_str() {
        context
            .vendors
            .iter()
            .find(|item| item["id"] == vendor && models::vendor_has_credentials(item))
    } else {
        context.providers.iter().find(|item| {
            item["id"] == context.bot["provider"] && models::cli_unavailable(item).is_none()
        })
    }
}
pub fn files_available(context: &MentionContext<'_>) -> bool {
    context.files_enabled && has_files(context.bot) && context.people.is_none()
}
/// Whether the files of this Bot's folder can be attached. The server refuses someone who only
/// chats with a team Bot.
pub fn has_files(bot: &Value) -> bool {
    bot["project"].as_str().is_some_and(|path| !path.is_empty())
        && bot["special"].as_str().is_none_or(str::is_empty)
        && !bot["members"].is_array()
        && !crate::model::chat_only(bot)
}
/// Marker prefix on `LoadMentionFiles.path` that routes to fuzzy workspace file search.
pub const SEARCH_PREFIX: &str = "?search=";

/// Leading `/` slash command trigger at the beginning of the composer draft.
pub fn slash_trigger(draft: &str, selection: Option<Selection>, scope: &Scope) -> Option<Trigger> {
    let selection = selection.unwrap_or(Selection {
        start: draft.len(),
        end: draft.len(),
    });
    if selection.start != selection.end || !draft.is_char_boundary(selection.end) {
        return None;
    }
    let before = &draft[..selection.end];
    let rest = before.strip_prefix('/')?;
    if rest.chars().any(|ch| ch.is_whitespace() || ch == '/') {
        return None;
    }
    Some(Trigger {
        scope: scope.clone(),
        start: 0,
        end: selection.end,
        marker: '/',
        query: rest.to_lowercase(),
        typed_query: rest.into(),
    })
}

pub fn listing_request(scope: &Scope, path: &str) -> Result<HttpAction, String> {
    if !valid_id(&scope.conversation.bot, 128) {
        return Err("工作目录路径无效。".into());
    }
    if let Some(query) = path.strip_prefix(SEARCH_PREFIX) {
        let mut url = format!(
            "/bots/{}/files/search?q={}&limit=30",
            encode(&scope.conversation.bot),
            encode(query)
        );
        if !scope.conversation.thread.is_empty() {
            url.push_str("&thread=");
            url.push_str(&encode(&scope.conversation.thread));
        }
        return Ok(HttpAction {
            scope: scope.clone(),
            method: Method::Get,
            path: url,
            body: None,
        });
    }
    if !workspace_path(path, true) {
        return Err("工作目录路径无效。".into());
    }
    Ok(HttpAction {
        scope: scope.clone(),
        method: Method::Get,
        path: format!(
            "/bots/{}/files?path={}",
            encode(&scope.conversation.bot),
            encode(path)
        ),
        body: None,
    })
}
pub fn choices(
    trigger: &Trigger,
    context: &MentionContext<'_>,
    folder: Option<&str>,
    listing: Option<&WorkspaceListing>,
) -> Vec<Choice> {
    if trigger.scope != *context.scope || context.bot["id"] != context.scope.conversation.bot {
        return Vec::new();
    }
    let query = &trigger.query;
    let mut rows = Vec::new();
    let files = files_available(context);
    let browsing = folder.is_some() && files;
    let plugins = context
        .mentions
        .and_then(|mentions| mentions.plugins.as_deref())
        .unwrap_or(&[]);
    let widgets = context
        .mentions
        .and_then(|mentions| mentions.widgets.as_deref())
        .unwrap_or(&[]);
    if browsing && let Some(folder) = folder.filter(|path| !path.is_empty()) {
        let parent = folder
            .rsplit_once(['/', '\\'])
            .map_or("", |(parent, _)| parent)
            .replace('\\', "/");
        rows.push(Choice {
            id: "parent".into(),
            title: t("上一级"),
            source: folder.into(),
            kind: ChoiceKind::ParentFolder { path: parent },
        });
    }
    if !browsing {
        if files && matches(query, &[&t("工作目录文件"), &t("文件"), "files"]) {
            rows.push(Choice {
                id: "files".into(),
                title: t("工作目录文件"),
                source: t("文件"),
                kind: ChoiceKind::WorkspaceRoot,
            });
        }
        if let Some(people) = context.people
            && context.bot["room_mode"] != crate::model::COMMANDER
        {
            let members = context.bot["members"]
                .as_array()
                .map(|ids| ids.iter().filter_map(Value::as_str).collect::<HashSet<_>>());
            for person in people {
                if let Some(id) = person["id"].as_str()
                    && members.as_ref().is_none_or(|members| members.contains(id))
                    && let Some(name) = person["name"].as_str()
                    && matches(query, &[name])
                {
                    rows.push(Choice {
                        id: format!("bot:{id}"),
                        title: name.into(),
                        source: "Bot".into(),
                        kind: ChoiceKind::Person {
                            id: id.into(),
                            name: name.into(),
                        },
                    });
                }
            }
            let name = t("所有人");
            if matches(query, &[&name]) {
                rows.push(Choice {
                    id: "bot:everyone".into(),
                    title: name.clone(),
                    source: "Bot".into(),
                    kind: ChoiceKind::Person {
                        id: "everyone".into(),
                        name,
                    },
                });
            }
        } else if context.people.is_none() {
            if !crate::model::chat_only(context.bot) {
                if context.company_models {
                    for group in models::company_groups(context.vendors) {
                        let provider = group["provider"].as_str().unwrap_or_default();
                        let vendor = group["vendor"].as_str().unwrap_or_default();
                        let label = group["name"].as_str().unwrap_or(vendor);
                        for row in group.list("rows") {
                            let Some(id) = row["id"].as_str() else {
                                continue;
                            };
                            let name = row["name"].as_str().unwrap_or(id);
                            if matches(query, &[name, id, label, &t("模型"), "models"]) {
                                rows.push(Choice {
                                    id: format!("model:{vendor}:{id}"),
                                    title: name.into(),
                                    source: format!("{}\u{2003}{label}", t("模型")),
                                    kind: ChoiceKind::Model(ModelMention {
                                        provider: provider.into(),
                                        vendor: Some(vendor.into()),
                                        model: id.into(),
                                    }),
                                });
                            }
                        }
                    }
                } else if let Some(source) = source(context) {
                    for option in source.list("models") {
                        let Some(id) = option.str_nonempty("id") else {
                            continue;
                        };
                        let name = option["name"].as_str().unwrap_or(id);
                        if (strings(&source["hidden"]).any(|hidden| hidden == id)
                            && context.bot["model"] != id)
                            || !matches(query, &[name, id, &t("模型"), "models"])
                        {
                            continue;
                        }
                        rows.push(Choice {
                            id: format!("model:{id}"),
                            title: name.into(),
                            source: t("模型"),
                            kind: ChoiceKind::Model(ModelMention {
                                provider: context.bot["provider"].as_str().unwrap_or("").into(),
                                vendor: context.bot["vendor"].as_str().map(str::to_owned),
                                model: id.into(),
                            }),
                        });
                    }
                }
            }
            for plugin in context.connectors {
                let (Some(id), Some(name)) = (plugin["id"].as_str(), plugin["name"].as_str())
                else {
                    continue;
                };
                if plugin["status"] != "connected"
                    || context.bot["connectors"]
                        .as_array()
                        .is_some_and(|allowed| !allowed.iter().any(|item| item == id))
                    || plugins.iter().any(|selected| selected == id)
                    || plugins.len() >= MAX_MENTIONS
                    || !matches(query, &[id, name, &t("插件"), "plugins"])
                {
                    continue;
                }
                rows.push(Choice {
                    id: format!("plugin:{id}"),
                    title: name.into(),
                    source: t("插件"),
                    kind: ChoiceKind::Plugin { id: id.into() },
                });
            }
        }
        if widgets.len() < MAX_MENTIONS {
            for island in context.islands {
                let (Some(id), Some(name)) = (island["id"].as_str(), island["name"].as_str())
                else {
                    continue;
                };
                let title = crate::view::connector_widget::name(island).unwrap_or_default();
                if crate::view::connector_widget::read_only(island)
                    || !matches(query, &[&title, name, &t("挂件"), "widgets"])
                    || widgets.iter().any(|widget| widget.id == id)
                {
                    continue;
                }
                rows.push(Choice {
                    id: format!("widget:{id}"),
                    title,
                    source: t("挂件"),
                    kind: ChoiceKind::Widget(WidgetMention {
                        id: id.into(),
                        name: name.into(),
                    }),
                });
            }
        }
    }
    if browsing || (files && !query.is_empty()) {
        let listing = listing.filter(|listing| {
            listing.scope == *context.scope && listing.path == folder.unwrap_or("")
        });
        for file in listing.into_iter().flat_map(|listing| &listing.entries) {
            let (Some(name), Some(path)) = (file["name"].as_str(), file["path"].as_str()) else {
                continue;
            };
            let directory = file["directory"] == true;
            let size = file["size_bytes"].as_u64().unwrap_or(0);
            if !workspace_path(path, false)
                || !matches(query, &[name, path])
                || (!directory && size > MAX_FILE_BYTES)
            {
                continue;
            }
            rows.push(Choice {
                id: format!("file:{path}"),
                title: name.into(),
                source: if directory {
                    t("文件夹")
                } else {
                    t("文件")
                },
                kind: if directory {
                    ChoiceKind::Folder { path: path.into() }
                } else {
                    ChoiceKind::File {
                        path: path.into(),
                        size,
                    }
                },
            });
        }
    }
    rows
}
pub fn workspace_path(path: &str, root: bool) -> bool {
    if path.is_empty() {
        return root;
    }
    path.len() <= 4096
        && !path.starts_with(['/', '\\'])
        && !path.chars().any(char::is_control)
        && !path
            .split(['/', '\\'])
            .any(|part| part == ".." || part == ".")
        && !(path.as_bytes().get(1) == Some(&b':'))
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PickEffect {
    Mentions(Mentions),
    AttachWorkspace {
        scope: Scope,
        path: String,
        size: u64,
    },
    Browse(String),
    BrowseSpace(String),
    AttachSpace {
        path: String,
        name: String,
        folder: bool,
    },
    Text,
}
pub struct Picked {
    pub draft: String,
    pub caret: usize,
    pub effect: PickEffect,
}
pub fn pick(
    current: &Scope,
    called: &Trigger,
    choice: &Choice,
    draft: &str,
    mentions: Option<&Mentions>,
) -> Result<Picked, String> {
    called.scope.ensure_current(current)?;
    let fresh = trigger(
        draft,
        Some(Selection {
            start: called.end,
            end: called.end,
        }),
        current,
    )
    .ok_or("引用位置已经改变，请重新输入 @。")?;
    if fresh != *called {
        return Err("引用位置已经改变，请重新选择。".into());
    }
    let mut next = mentions.cloned().unwrap_or_default();
    let (replacement, effect) = match &choice.kind {
        ChoiceKind::WorkspaceRoot => (called.marker.to_string(), PickEffect::Browse(String::new())),
        ChoiceKind::ParentFolder { path } | ChoiceKind::Folder { path } => {
            if !workspace_path(path, true) {
                return Err("工作目录路径无效。".into());
            }
            (called.marker.to_string(), PickEffect::Browse(path.clone()))
        }
        ChoiceKind::File { path, size } => {
            if !workspace_path(path, false) || *size > MAX_FILE_BYTES {
                return Err("文件无法作为附件，请重新选择。".into());
            }
            (
                String::new(),
                PickEffect::AttachWorkspace {
                    scope: current.clone(),
                    path: path.clone(),
                    size: *size,
                },
            )
        }
        ChoiceKind::SpaceFolder { path } => (
            called.marker.to_string(),
            PickEffect::BrowseSpace(path.clone()),
        ),
        ChoiceKind::SpaceItem { path, name, folder } => (
            String::new(),
            PickEffect::AttachSpace {
                path: path.clone(),
                name: name.clone(),
                folder: *folder,
            },
        ),
        ChoiceKind::Person { name, .. } => (format!("@{name} "), PickEffect::Text),
        ChoiceKind::Model(model) => {
            next.model = Some(model.clone());
            (String::new(), PickEffect::Mentions(next))
        }
        ChoiceKind::Plugin { id } => {
            let plugins = next.plugins.get_or_insert_default();
            if plugins.iter().any(|selected| selected == id) {
                return Err("这个插件已经选中。".into());
            }
            plugins.push(id.clone());
            (String::new(), PickEffect::Mentions(next))
        }
        ChoiceKind::Widget(widget) => {
            let widgets = next.widgets.get_or_insert_default();
            if widgets.iter().any(|selected| selected.id == widget.id) {
                return Err("这个挂件已经选中。".into());
            }
            widgets.push(widget.clone());
            (String::new(), PickEffect::Mentions(next))
        }
    };
    if let PickEffect::Mentions(mentions) = &effect {
        mentions.validate()?;
    }
    let draft = format!(
        "{}{}{}",
        &draft[..called.start],
        replacement,
        &draft[called.end..]
    );
    let caret = called.start + replacement.len();
    Ok(Picked {
        draft,
        caret,
        effect,
    })
}
