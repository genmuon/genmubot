//! Space: the Bot's own folder there, then the files sent in the chat and the documents it
//! cites; a Bot working in a folder of the owner's has that folder browsed instead. Metadata only.
use super::{BotAction, Kit, Resource, State, Tab, col, error, heading, muted, request, row, tr};
use crate::theme::FocusHalo as _;
use crate::{
    attachments::{attachment_kind, file_kind},
    model::Action,
};
use rune::El;
use rune::{el, text};
use serde_json::Value;

#[derive(Default)]
pub(super) struct LibraryState {
    folder: Option<String>,
    preview: bool,
}

fn current(s: &State, bot: &str) -> bool {
    super::showing(s)
        && s.bot_details.bot.as_deref() == Some(bot)
        && s.bot_details.tab == Some(Tab::Library)
}

fn space_folder(bot: &str) -> String {
    format!("bots/{bot}")
}

pub(super) fn read(s: &mut State, bot: &str) {
    super::super::space::for_mention(s, &space_folder(bot), true);
    read_files(s, bot);
    if let Some(path) = s.bot_details.library.folder.clone() {
        read_folder(s, bot, &path);
    }
}

fn read_files(s: &mut State, bot: &str) {
    request(
        s,
        BotAction::ReadLibraryFiles { bot: bot.into() },
        Resource::LibraryFiles(bot.into()),
    );
}

fn read_folder(s: &mut State, bot: &str, path: &str) {
    request(
        s,
        BotAction::ReadLibraryFolder {
            bot: bot.into(),
            path: path.into(),
        },
        Resource::LibraryFolder {
            bot: bot.into(),
            path: path.into(),
        },
    );
}

fn choose_folder(s: &mut State, bot: &str, path: Option<String>) {
    if !current(s, bot) {
        return;
    }
    if let Some(path) = path.as_deref() {
        read_folder(s, bot, path);
    }
    s.bot_details.library.folder = path;
}

fn entries<'a>(s: &'a State, key: &str, field: &str) -> impl DoubleEndedIterator<Item = &'a Value> {
    s.panel_cache
        .get(key)
        .and_then(|result| result[field].as_array())
        .into_iter()
        .flatten()
}

fn sent_id(item: &Value) -> Option<&str> {
    item["id"].as_str().filter(|id| {
        !id.is_empty()
            && id.len() <= 200
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    })
}

fn workspace_child<'a>(item: &'a Value, folder: &str) -> Option<(&'a str, &'a str)> {
    let name = item["name"].as_str()?;
    let path = item["path"].as_str()?;
    if !crate::composition::workspace_path(path, false) || name.is_empty() {
        return None;
    }
    let (parent, child) = path.rsplit_once('/').unwrap_or(("", path));
    if parent != folder || child != name {
        return None;
    }
    if folder.is_empty()
        && (name.starts_with('.')
            || matches!(
                name,
                "AGENTS.md" | "CLAUDE.md" | "GEMINI.md" | "MEMORY.md" | "skills" | "images"
            ))
    {
        return None;
    }
    Some((name, path))
}

pub(super) fn take_preview(s: &mut State) -> bool {
    std::mem::take(&mut s.bot_details.library.preview)
}

fn glyph(k: &Kit, icon: &'static rune::Icon) -> El {
    rune::icon(icon, 20.0).color(k.c.icon_base).a11y_hidden()
}

fn chevron(k: &Kit) -> El {
    rune::icon(&super::super::icons::CHEVRON_RIGHT, 14.0)
        .color(k.c.icon_base)
        .a11y_hidden()
}

fn download(
    k: &Kit,
    key: String,
    name: &str,
    disabled: bool,
    press: impl Fn(&mut State) + 'static,
) -> El {
    // A key inside the Bot settings card is the secondary one, not glass on glass.
    use super::super::icon_key::{Look, icon_key};
    icon_key(
        key,
        genmubot_client_core::i18n::t("下载 {0}", &[name]),
        &super::super::icons::DOWNLOAD,
        28.0,
        k,
        Look::secondary().disabled(disabled),
        press,
    )
    .help(tr("下载"))
}

type Open = Option<Box<dyn Fn(&mut State)>>;

/// FileRow: a file a press can show opens its preview; the rest carry a download key.
#[allow(clippy::too_many_arguments)]
fn file_row(
    s: &State,
    k: &Kit,
    key: String,
    name: &str,
    ink: rune::Color,
    subtitle: Option<String>,
    open: Open,
    fetch: impl Fn(&mut State) + 'static,
) -> El {
    let lead = glyph(k, &super::super::panels::icons::FILE_TEXT);
    match open {
        Some(open) => {
            super::super::list_row_loose(k, key, lead, name, ink, subtitle, Some(chevron(k)))
                .role("button")
                .label(genmubot_client_core::i18n::t("打开 {0}", &[name]))
                .focusable(s.ready)
                .focus_halo(k, crate::theme::radius::MD)
                .hover(crate::theme::hover_fill(k))
                .on_press(move |s: &mut State| {
                    if s.ready {
                        open(s)
                    }
                })
        }
        None => {
            let trailing = download(k, format!("{key}-download"), name, !s.ready, fetch);
            super::super::list_row_loose(k, key, lead, name, ink, subtitle, Some(trailing))
        }
    }
}

fn sent(s: &State, k: &Kit, bot: &str, listed: &[Value]) -> El {
    let resource = Resource::LibraryFiles(bot.into());
    let key = resource.path();
    let section = col()
        .key("bot-library-files")
        .w_full()
        .gap(5.0)
        .child(heading("文件", k));
    let mut rows = Vec::new();
    for item in entries(s, &key, "attachments")
        .rev()
        .filter(|file| file["status"] == "sent")
    {
        let (Some(id), Some(name)) = (sent_id(item), item["filename"].as_str()) else {
            continue;
        };
        if item["bot_id"].as_str().is_some_and(|id| id != bot) {
            continue;
        }
        let (target, file, title) = (bot.to_owned(), id.to_owned(), name.to_owned());
        let source = tr(if item["from"] == "bot" {
            "它发的"
        } else {
            "你发的"
        });
        let size = item["size_bytes"]
            .as_u64()
            .map(super::super::composer_attachments::file_size);
        let subtitle =
            size.map_or_else(|| source.clone(), |size| format!("{source}\u{2003}{size}"));
        let kind = attachment_kind(name);
        let open = kind.map(|_| {
            let (bot, file, title) = (target.clone(), file.clone(), title.clone());
            Box::new(move |s: &mut State| {
                if current(s, &bot) {
                    let sheet = s.panel.is_some();
                    super::super::content::open_file(s, bot.clone(), file.clone(), title.clone());
                    s.bot_details.library.preview = sheet;
                }
            }) as Box<dyn Fn(&mut State)>
        });
        let mail = (kind == Some("mail")).then(|| super::super::source_card::mail_title(item));
        rows.push(file_row(
            s,
            k,
            format!("bot-library-sent-{id}"),
            mail.as_deref().unwrap_or(name),
            k.c.text_base,
            Some(subtitle),
            open,
            move |s| {
                if current(s, &target) {
                    s.dispatch(Action::Download(crate::model::DownloadTarget::File {
                        bot: target.clone(),
                        id: file.clone(),
                        name: title.clone(),
                    }));
                }
            },
        ));
    }
    if s.selected.as_deref() == Some(bot) {
        for path in super::super::chat_side::documents(s) {
            if listed.iter().any(|item| item["path"] == path) {
                continue;
            }
            let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
            let key = format!("bot-library-doc-{path}");
            let open = Box::new(move |s: &mut State| super::super::space::go_to(s, &path));
            rows.push(file_row(
                s,
                k,
                key,
                &name,
                k.c.text_base,
                Some(tr("资料空间")),
                Some(open),
                |_| {},
            ));
        }
    }
    let has_entries = !rows.is_empty();
    let section = if has_entries {
        section.child(super::super::grouped(k, rows))
    } else {
        section
    };
    status(s, k, section, resource, has_entries, "没有文件")
}

fn folder(s: &State, k: &Kit, bot: &str) -> El {
    let open = s.bot_details.library.folder.is_some();
    let toggle = bot.to_owned();
    let head = super::super::quiet_disclosure(k, "bot-library-toggle", tr("工作目录"), open)
        .on_press(move |s: &mut State| {
            if s.ready {
                choose_folder(s, &toggle, (!open).then(String::new))
            }
        });
    let section = col()
        .key("bot-library-workspace")
        .w_full()
        .gap(2.0)
        .child(row().child(head));
    let Some(folder) = s.bot_details.library.folder.as_deref() else {
        return section;
    };
    let resource = Resource::LibraryFolder {
        bot: bot.into(),
        path: folder.into(),
    };
    let key = resource.path();
    let mut inner = col().w_full().gap(5.0);
    if !folder.is_empty() {
        let bot = bot.to_owned();
        let parent = folder
            .rsplit_once('/')
            .map_or("", |(parent, _)| parent)
            .to_owned();
        inner = inner.child(
            row()
                .key("bot-library-parent")
                .role("button")
                .label(format!("{}, {folder}", tr("返回")))
                .focusable(s.ready)
                .focus_halo(k, crate::theme::radius::MD)
                .w_full()
                .min_h(32.0)
                .px(10.0)
                .gap(10.0)
                .center_y()
                .radius(crate::theme::radius::MD)
                .hover(crate::theme::hover_fill(k))
                .child(
                    rune::icon(&super::super::panels::icons::CHEVRON_LEFT, 16.0)
                        .color(k.c.icon_base),
                )
                .child(
                    text(folder.to_owned())
                        .font(super::font(k, 13.0, 500.0))
                        .color(k.c.text_base)
                        .min_w(0.0)
                        .truncate(),
                )
                .on_press(move |s: &mut State| {
                    if s.ready {
                        choose_folder(s, &bot, Some(parent.clone()));
                    }
                }),
        );
    }
    let mut rows = Vec::new();
    for item in entries(s, &key, "entries") {
        let Some((name, path)) = workspace_child(item, folder) else {
            continue;
        };
        let (target, file, title) = (bot.to_owned(), path.to_owned(), name.to_owned());
        if item["directory"] == true {
            rows.push(
                super::super::list_row_loose(
                    k,
                    format!("bot-library-folder-{path}"),
                    glyph(k, &super::super::panels::icons::FOLDER),
                    name,
                    k.c.text_weak,
                    None,
                    Some(chevron(k)),
                )
                .role("button")
                .label(name.to_owned())
                .focusable(s.ready)
                .focus_halo(k, crate::theme::radius::MD)
                .hover(crate::theme::hover_fill(k))
                .on_press(move |s: &mut State| {
                    if s.ready {
                        choose_folder(s, &target, Some(file.clone()));
                    }
                }),
            );
        } else {
            let size = item["size_bytes"]
                .as_u64()
                .map(super::super::composer_attachments::file_size);
            let preview = crate::desktop::content::Request::WorkspaceFile {
                bot: target.clone(),
                path: file.clone(),
                name: title.clone(),
            };
            let open = file_kind(name).map(|_| {
                let bot = target.clone();
                Box::new(move |s: &mut State| {
                    if current(s, &bot) {
                        let sheet = s.panel.is_some();
                        super::super::content::open(s, preview.clone());
                        s.bot_details.library.preview = sheet;
                    }
                }) as Box<dyn Fn(&mut State)>
            });
            rows.push(file_row(
                s,
                k,
                format!("bot-library-file-{path}"),
                name,
                k.c.text_weak,
                size,
                open,
                move |s| {
                    if current(s, &target) {
                        s.dispatch(Action::Download(crate::model::DownloadTarget::Workspace {
                            bot: target.clone(),
                            path: file.clone(),
                            name: title.clone(),
                        }));
                    }
                },
            ));
        }
    }
    let has_entries = !rows.is_empty();
    if has_entries {
        inner = inner.child(super::super::grouped(k, rows));
    }
    let inner = status(s, k, inner, resource, has_entries, "空目录");
    section.child(
        row()
            .w_full()
            .pl(12.0)
            .my(2.0)
            .child(el().w(1.0).h_full().fill(crate::theme::separator(k)))
            .child(inner.pl(10.0).py(2.0).grow(1.0).min_w(0.0)),
    )
}

fn status(
    s: &State,
    k: &Kit,
    section: El,
    resource: Resource,
    has_entries: bool,
    empty: &str,
) -> El {
    let key = resource.path();
    let notice = if let Some(notice) = error(s, &key, k) {
        notice
    } else if has_entries {
        return section;
    } else if s.panel_cache.contains_key(&key) {
        return section.child(super::super::empty_note(k, empty));
    } else if s.bot_details.reading.contains(&key) {
        return section.child(super::super::loading(k));
    } else if !s.ready {
        return section;
    } else {
        super::card(k).child(muted(tr("未能加载文件列表"), k))
    };
    section.child(notice).child(
        super::super::compact_off(
            format!("bot-library-retry-{key}"),
            tr("重试"),
            k,
            !s.ready,
            move |s| match &resource {
                Resource::LibraryFiles(bot) if current(s, bot) => read_files(s, bot),
                Resource::LibraryFolder { bot, path }
                    if current(s, bot) && s.bot_details.library.folder.as_ref() == Some(path) =>
                {
                    read_folder(s, bot, path)
                }
                _ => {}
            },
        )
        .self_start(),
    )
}

/// What Space shows of the Bot's folder there, each opening in Space; none for a Bot
/// working in a folder of the owner's.
fn space(s: &State, k: &Kit, items: &[Value]) -> Option<El> {
    let rows: Vec<_> = items
        .iter()
        .filter_map(|item| {
            let path = item["path"].as_str()?;
            // These built-in documents have their own settings page. Keep user files intact.
            if item["fixed"] == true
                && matches!(path.rsplit('/').next(), Some("memory" | "persona"))
            {
                return None;
            }
            let path = path.to_owned();
            let name = super::super::space::title(item);
            let icon = if item["kind"] == "folder" {
                &super::super::panels::icons::FOLDER
            } else {
                &super::super::panels::icons::FILE_TEXT
            };
            Some(
                super::super::list_row_loose(
                    k,
                    format!("bot-library-space-{path}"),
                    glyph(k, icon),
                    &name,
                    k.c.text_base,
                    None,
                    Some(chevron(k)),
                )
                .role("button")
                .label(genmubot_client_core::i18n::t("打开 {0}", &[&name]))
                .focusable(s.ready)
                .focus_halo(k, crate::theme::radius::MD)
                .hover(crate::theme::hover_fill(k))
                .on_press(move |s: &mut State| {
                    if s.ready {
                        super::super::space::go_to(s, &path)
                    }
                }),
            )
        })
        .collect();
    (!rows.is_empty()).then(|| super::super::grouped(k, rows))
}

pub(super) fn view(s: &State, k: &Kit, bot: &Value) -> El {
    let id = bot["id"].as_str().unwrap_or_default();
    let mut root = col().w_full().gap(16.0);
    let items = super::super::space::mention_items(s, &space_folder(id))
        .and_then(Result::ok)
        .unwrap_or_default();
    root = root.children(space(s, k, &items));
    root = root.child(sent(s, k, id, &items));
    if items.is_empty()
        && bot["project"].as_str().is_some_and(|path| !path.is_empty())
        && bot.get("members").is_none()
        && bot["special"].is_null()
    {
        root = root.child(folder(s, k, id));
    }
    root
}

#[cfg(test)]
#[test]
fn library_citations_do_not_repeat_rows_and_retry_only_reads_the_failed_list() {
    use rune::{Env, Runtime};
    use serde_json::json;

    let mut s = State {
        ready: true,
        fixture: true,
        panel: Some("bot-settings".into()),
        selected: Some("a".into()),
        bots: vec![json!({"id":"a"})],
        messages: vec![json!({"text":"[Report](<genmubot-space:bots/a/report>)"})],
        ..State::default()
    };
    s.bot_details.bot = s.selected.clone();
    s.bot_details.tab = Some(Tab::Library);
    s.bot_details.library.folder = Some("work".into());
    let path = Resource::LibraryFiles("a".into()).path();
    s.bot_details.errors.insert(path.clone(), "offline".into());
    crate::view::space::scene_folder(
        &mut s,
        "bots/a",
        vec![json!({"path":"bots/a/report","name":"Report","kind":"page"})],
    );
    let mut rt = Runtime::new(
        s,
        |s, _| view(s, &crate::theme::kit(false), &s.bots[0]),
        (320.0, 480.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert!(rt.find("bot-library-space-bots/a/report").is_some());
    assert!(rt.find("bot-library-doc-bots/a/report").is_none());
    crate::view::market::tests::tap(&mut rt, &format!("bot-library-retry-{path}"));
    assert!(
        matches!(rt.state.actions.as_slice(), [Action::BotOperation(BotAction::ReadLibraryFiles { bot })] if bot == "a")
    );
}
