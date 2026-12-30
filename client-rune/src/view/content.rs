//! File viewer chrome for native previews and the restricted document webview.
use super::*;
use crate::{content_host::ContentSpec, desktop::content::Request, model::DownloadTarget};

pub(crate) mod image_region;

pub(super) fn open_file(s: &mut State, bot: String, id: String, name: String) {
    open(s, Request::File { bot, id, name });
}

/// A Bot's link to a file in its folder, as Codex and Claude write them: the full path, a
/// `file://` one, or a path from the folder, maybe with `:12` or `#L12` after it. It opens as the
/// library's files do, or downloads; anything else is not a file of a Bot's.
struct ResolvedBotFile {
    bot: String,
    path: String,
    line: Option<(u32, u32)>,
}

pub(super) fn open_bot_file(s: &mut State, link: &str, from: Option<&str>) -> bool {
    let Some(ResolvedBotFile { bot, path, line }) = bot_file_with_line(s, link, from) else {
        return false;
    };
    let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
    if crate::attachments::file_kind(&name).is_some() {
        open(s, Request::WorkspaceFile { bot, path, name });
        s.content_line = line;
    } else {
        s.dispatch(Action::Download(DownloadTarget::Workspace {
            bot,
            path,
            name,
        }));
    }
    true
}

/// One spelling of a path: `/` between parts, and on Windows no `\\?\` before the drive (a Bot's
/// folder is kept canonical, with it) and no `/` before it (`file:///C:/…`).
fn plain(path: &str) -> String {
    let path = path.replace('\\', "/");
    // `\\?\UNC\server\share` is the share `\\server\share`.
    if let Some(share) = path.strip_prefix("//?/UNC/") {
        return format!("//{share}");
    }
    let path = path.strip_prefix("//?/").unwrap_or(&path);
    match path.strip_prefix('/') {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.to_owned(),
        _ => path.to_owned(),
    }
}

fn parse_line_token(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    let without_prefix = trimmed
        .strip_prefix('L')
        .or_else(|| trimmed.strip_prefix('l'))
        .unwrap_or(trimmed);
    let digits_end = without_prefix
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(without_prefix.len());
    if digits_end == 0 {
        return None;
    }
    let rest = &without_prefix[digits_end..];
    if !rest.is_empty() {
        let col = rest
            .strip_prefix('C')
            .or_else(|| rest.strip_prefix('c'))
            .or_else(|| rest.strip_prefix(':'))?;
        if col.is_empty() || !col.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    without_prefix[..digits_end]
        .parse::<u32>()
        .ok()
        .filter(|&n| n >= 1)
}

pub(crate) fn parse_fragment_lines(fragment: &str) -> Option<(u32, u32)> {
    let fragment = fragment.trim();
    if fragment.is_empty() {
        return None;
    }
    if let Some((left, right)) = fragment.split_once('-') {
        let start = parse_line_token(left)?;
        let end = parse_line_token(right)?;
        Some((start.min(end), start.max(end)))
    } else {
        let line = parse_line_token(fragment)?;
        Some((line, line))
    }
}

fn bot_file_with_line(s: &State, link: &str, from: Option<&str>) -> Option<ResolvedBotFile> {
    // `notes.md:12`, `notes.md:12:3`, `notes.md#L12`, or `notes.md#L12-L30`: resolve the file
    // while preserving any cited 1-based line or line range.
    let (before_hash, fragment) = match link.split_once('#') {
        Some((head, tail)) => (head, Some(tail)),
        None => (link, None),
    };
    let mut bare = before_hash;
    let mut stripped_numbers: Vec<u32> = Vec::new();
    for _ in 0..2 {
        if let Some((file, num)) = bare.rsplit_once(':')
            && !num.is_empty()
            && num.bytes().all(|b| b.is_ascii_digit())
        {
            if let Ok(parsed_num) = num.parse::<u32>() {
                stripped_numbers.push(parsed_num);
            }
            bare = file;
        }
    }
    // In `path:42`, `stripped_numbers` is `[42]`. In `path:42:10`, `:10` is stripped first and
    // `:42` second, so the last stripped entry is the target line number.
    let colon_line = stripped_numbers
        .last()
        .copied()
        .filter(|&n| n >= 1)
        .map(|n| (n, n));
    let target_line = fragment.and_then(parse_fragment_lines).or(colon_line);
    let parsed = url::Url::parse(bare);
    let (path, host) = match &parsed {
        // The file is on the backend. An authority is part of a Windows UNC path.
        Ok(url) if url.scheme() == "file" => (url.path(), url.host_str()),
        // A Windows drive reads as a one-letter scheme.
        Ok(url) if url.scheme().len() > 1 => return None,
        _ => (bare, None),
    };
    // `Mac%20SSH.md` is the file `Mac SSH.md`.
    let path = percent_encoding::percent_decode_str(path)
        .decode_utf8()
        .ok()?;
    let path = match host {
        Some(host) => plain(&format!("//{host}{path}")),
        None => plain(&path),
    };
    let path = path.as_str();
    let windows = s.boot["platform"] == "windows";
    let ours = |bot: &Value| {
        let folder = plain(bot["project"].as_str()?);
        // A group has no folder of its own: "" would hold every path.
        let folder = Some(folder.trim_end_matches('/')).filter(|f| !f.is_empty())?;
        // Match the backend's case rules and keep the spelling of the requested file.
        let rest = if windows {
            let (prefix, rest) = path.split_at_checked(folder.len())?;
            prefix.eq_ignore_ascii_case(folder).then_some(rest)?
        } else {
            path.strip_prefix(folder)?
        };
        let rest = rest.strip_prefix('/')?;
        Some((bot["id"].as_str()?.to_owned(), rest.to_owned()))
    };
    let selected = s
        .bots
        .iter()
        .find(|b| b["id"].as_str() == from.or(s.selected.as_deref()));
    let (bot, path) = if path.starts_with('/') || path.as_bytes().get(1) == Some(&b':') {
        // The Bot that wrote it first, else the chat's; a group's members each have their own.
        selected
            .and_then(ours)
            .or_else(|| s.bots.iter().find_map(ours))?
    } else {
        (
            selected?["id"].as_str()?.to_owned(),
            path.trim_start_matches("./").to_owned(),
        )
    };
    crate::composition::workspace_path(&path, false).then_some(ResolvedBotFile {
        bot,
        path,
        line: target_line,
    })
}

pub fn open(s: &mut State, request: Request) {
    let image = image_region::open(s, &request);
    let mail = source_card::open_mail(s, &request);
    // A phone has no web view to preview in: the file comes down and its shell shows it.
    if cfg!(any(target_os = "ios", target_os = "android"))
        && mail.is_none()
        && image.is_none()
        && let Some(action) = on_phone(&request)
    {
        return s.dispatch(action);
    }
    super::bot_details::take_library_preview(s);
    s.content_status =
        (mail.is_none() && image.is_none() && super::space::sheet::attachment(&request).is_none())
            .then(|| tr("正在读取…"));
    s.source_preview = mail;
    s.image_region = image;
    s.content = Some(request);
    s.content_line = None;
    s.content_link = None;
    super::popout::show(s, "content");
}

pub fn close(s: &mut State) {
    s.panel = super::bot_details::take_library_preview(s).then(|| "bot-settings".into());
    s.content = None;
    s.content_line = None;
    s.content_status = None;
    s.content_link = None;
    s.image_region = None;
    s.source_preview = None;
}

pub(super) fn panel(s: &State, k: &Kit) -> El {
    pane(s, k, None)
}

pub(super) fn widget(s: &State, k: &Kit, id: &str, size: [f32; 2]) -> El {
    pane(s, k, Some((id, size)))
}

fn take_link(s: &mut State, widget: Option<&str>) -> Option<String> {
    match widget {
        Some(id) if super::island_dock::mail_visible(s, id) => {
            s.island_dock.feedback.get_mut(id)?.link.take()
        }
        Some(_) => None,
        None => s.content_link.take(),
    }
}

/// What a phone, with no web view to preview in, does with a file that is not a picture.
fn on_phone(request: &Request) -> Option<Action> {
    match request {
        Request::CompanyFile { route, name } => Some(Action::Download(DownloadTarget::View {
            route: route.clone(),
            name: name.clone(),
        })),
        _ => download_of(request).map(|(_, action)| action),
    }
}

/// What downloads the file a request previews, and the file's name.
fn download_of(request: &Request) -> Option<(&str, Action)> {
    Some(match request {
        Request::File { bot, id, name } => (
            name,
            Action::Download(DownloadTarget::File {
                bot: bot.clone(),
                id: id.clone(),
                name: name.clone(),
            }),
        ),
        Request::WorkspaceFile { bot, path, name } => (
            name,
            Action::Download(DownloadTarget::Workspace {
                bot: bot.clone(),
                path: path.clone(),
                name: name.clone(),
            }),
        ),
        Request::SpaceFile { path, name } => (
            name,
            Action::Download(DownloadTarget::Space {
                path: path.clone(),
                name: name.clone(),
            }),
        ),
        Request::Receipt { route, name } => (
            name,
            Action::Download(DownloadTarget::Bytes {
                route: route.clone(),
                name: name.clone(),
                limit: crate::attachments::MAX_FILE_BYTES,
                open: false,
            }),
        ),
        Request::Page(_) | Request::CompanyFile { .. } | Request::CodePreview { .. } => {
            return None;
        }
    })
}

fn download(s: &State, k: &Kit) -> Option<El> {
    let (name, action) = download_of(s.content.as_ref()?)?;
    Some(icon_button_off(
        "content-download",
        genmubot_client_core::i18n::t("下载 {0}", &[name]),
        &icons::DOWNLOAD,
        28.0,
        k,
        !s.ready,
        move |s| s.dispatch(action.clone()),
    ))
}

/// Types into the file shown: where it is in Space, or a copy put in My files when it came with
/// a message or is a Bot's.
fn edit(s: &State, k: &Kit) -> Option<El> {
    use super::space;
    let key = |label: &str, action: Box<dyn Fn(&mut State)>| {
        icon_button_off(
            "content-edit",
            tr(label),
            &super::panels::icons::PENCIL,
            28.0,
            k,
            !s.ready,
            action,
        )
    };
    let copy = |url: Result<String, String>, name: &str| {
        let (url, name) = (url.ok().filter(|_| space::keeps(name))?, name.to_owned());
        Some(key(
            "存到我的资料并编辑",
            Box::new(move |s| space::keep_copy(s, url.clone(), name.clone())),
        ))
    };
    match s.content.as_ref()? {
        Request::SpaceFile { path, name } if space::editable(s, path) => {
            let (path, name) = (path.clone(), name.clone());
            Some(key(
                "编辑",
                Box::new(move |s| {
                    close(s);
                    space::edit(s, &path, &name);
                }),
            ))
        }
        Request::File { bot, id, name } => {
            copy(crate::desktop::downloads::attachment_route(bot, id), name)
        }
        Request::WorkspaceFile { bot, path, name } => {
            copy(crate::desktop::downloads::workspace_route(bot, path), name)
        }
        _ => None,
    }
}

fn pane(s: &State, k: &Kit, placement: Option<(&str, [f32; 2])>) -> El {
    let widget = placement.map(|(id, _)| id);
    let item = widget.and_then(|id| super::island_dock::island(s, id));
    let answer = item.is_some_and(|item| item["kind"] == "reply");
    let mut file = false;
    let title = match widget {
        Some(_) => item
            .and_then(super::connector_widget::name)
            .unwrap_or_else(|| tr("挂件")),
        None if s.source_preview.is_some() => s.source_preview.as_ref().unwrap().title(),
        None => match s.content.as_ref() {
            Some(
                Request::File { name, .. }
                | Request::WorkspaceFile { name, .. }
                | Request::SpaceFile { name, .. }
                | Request::Receipt { name, .. }
                | Request::CompanyFile { name, .. },
            ) => {
                file = true;
                name.clone()
            }
            Some(Request::Page(ContentSpec::Mail { .. })) => tr("邮件"),
            Some(Request::CodePreview { title, .. }) => title.clone(),
            _ => tr("附件"),
        },
    };
    let connector = item.and_then(super::connector_widget::kind);
    // The sheet's own preview and a letter's page keep the reading layout's sides; a file's
    // preview page sets its own (documents.rs, viewer.css).
    let bleed = widget.is_none()
        && s.content.as_ref().is_some_and(|request| {
            super::space::sheet::attachment(request).is_some()
                || matches!(request, Request::Page(_))
        });
    let slot = if let (Some(kind), Some((id, size))) = (connector, placement) {
        super::connector_widget::body(s, k, id, kind, size)
    } else if let Some((id, size)) = placement
        && answer
    {
        super::widget::answers::pane(s, k, id, size[0] - 24.)
    } else if let Some(id) = widget {
        super::widget::body(s, k, id)
    } else if let Some(p) = &s.source_preview {
        source_card::panel(s, k, p)
    } else if let Some(image) = image_region::current(s) {
        image_region::panel(s, k, image)
    } else if s
        .content
        .as_ref()
        .and_then(super::space::sheet::attachment)
        .is_some()
    {
        super::space::sheet::view(s, k, super::space::sheet::PREVIEW, false)
    } else {
        slot(s, k, None)
    };
    let header = match widget {
        Some(id) => super::island_dock::header("content-header")
            // A team widget's mark follows its name, apart from the keys at the end.
            .child(
                row()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(4.0)
                    .center_y()
                    .children(super::island_dock::heading_mark(s, k, id))
                    .child(
                        text(title.clone())
                            .key("widget-heading")
                            .role("heading")
                            .help(title)
                            .font(font(k, 15.0, 600.0))
                            .color(k.c.text_base)
                            .min_w(0.0)
                            .shrink()
                            .max_lines(1),
                    )
                    .children(item.and_then(|item| super::connector_widget::team_mark(item, k))),
            ),
        None => {
            let line_badge = s.content_line.map(|(start, end)| {
                let label = if start == end {
                    format!("L{start}")
                } else {
                    format!("L{start}–L{end}")
                };
                row()
                    .key("content-line-badge")
                    .px(7.0)
                    .py(2.0)
                    .radius(crate::theme::radius::PILL)
                    .fill(crate::theme::accent_wash(k, crate::theme::well_fill(k)))
                    .child(
                        text(label)
                            .font(font(k, 12.0, 600.0).mono())
                            .color(k.c.text_accent),
                    )
            });
            let heading = super::reader::title(s, k, "content-title", title.clone());
            super::reader::bar("content-header")
                .child(if file {
                    heading.truncate_middle().help_when_truncated(title)
                } else {
                    heading
                })
                .children(line_badge)
        }
    };
    let header = match widget {
        Some(id) => {
            let read_only_refresh = (item.is_some_and(super::connector_widget::read_only)
                && !super::island_dock::detached(s, id))
            .then(|| {
                connector
                    .map(|kind| super::connector_widget::refresh_key(s, k, id, kind))
                    .or_else(|| {
                        (!answer)
                            .then(|| super::widget::refresh_key(s, k, id))
                            .flatten()
                    })
            })
            .flatten();
            super::island_dock::header_actions(
                s,
                k,
                id,
                "content-header",
                header,
                read_only_refresh,
                format!("island-minimize-{id}"),
            )
        }
        None => super::reader::head(
            k,
            header
                .children(image_region::select_button(s, k))
                .children(edit(s, k))
                .children(download(s, k))
                .child(super::full_key(s, k))
                .child(icon_button(
                    "content-close",
                    tr("关闭面板"),
                    &icons::X,
                    28.,
                    k,
                    close,
                )),
        ),
    };
    let side = if widget.is_some() {
        12.0
    } else if bleed {
        super::reader::SIDE
    } else {
        0.0
    };
    let body = col()
        .key("content-dialog")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(header)
        .child(
            col()
                .key("content-body")
                .grow(1.0)
                .min_h(0.0)
                .px(side)
                .pt(if bleed { super::reader::TOP } else { 0.0 })
                // The card's lower corners are rounded: the preview stops above them.
                .pb(12.0)
                .child(super::readable::readable(slot)),
        );
    if widget.is_some() {
        return body;
    }
    body.child(feedback(s, k, None))
}

fn feedback(s: &State, k: &Kit, widget: Option<&str>) -> El {
    let mut body = col().w_full();
    let status = match widget {
        Some(id) => s
            .island_dock
            .feedback
            .get(id)
            .and_then(|f| f.status.as_deref()),
        None => s.content_status.as_deref(),
    };
    if let Some(status) = status {
        // Every other status is a failure.
        let reading =
            matches!(status, "正在读取内容…" | "正在打开文件…") || status == tr("正在读取…");
        let line = if reading {
            text(genmubot_client_core::i18n::t_server(status))
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .wrap_anywhere()
        } else {
            super::field::field_error(k, status)
        };
        let side = if widget.is_some() {
            12.0
        } else {
            super::reader::SIDE
        };
        body = body.child(line.key("content-status").px(side).pb(10.0));
    }
    body
}

/// The link waiting for its answer and the widget it came from, the panel's before a docked
/// letter's. A page that is no longer in front asks nothing.
pub(super) fn pending_link(s: &State) -> Option<(Option<&str>, &str)> {
    if s.panel.as_deref() == Some("content")
        && let Some(url) = s.content_link.as_deref()
    {
        return Some((None, url));
    }
    s.island_dock
        .feedback
        .iter()
        .filter_map(|(id, feedback)| Some((id.as_str(), feedback.link.as_deref()?)))
        .filter(|(id, _)| super::island_dock::mail_visible(s, id))
        .min_by_key(|(id, _)| *id)
        .map(|(id, url)| (Some(id), url))
}

pub(super) fn dismiss_link(s: &mut State) {
    if let Some((id, _)) = pending_link(s) {
        let id = id.map(str::to_owned);
        take_link(s, id.as_deref());
    }
}

/// Where a link leads, without the rest of it: the site, or who a mailto writes to. Cut at 253
/// characters, the longest a name that resolves can be, so the card keeps its keys in view.
fn destination(url: &str) -> String {
    let Ok(url) = url::Url::parse(url) else {
        return String::new();
    };
    let leads = url.host_str().unwrap_or(url.path());
    match leads.char_indices().nth(253) {
        Some((cut, _)) => format!("{}…", &leads[..cut]),
        None => leads.to_owned(),
    }
}

/// The question a link asks before it opens, as ConfirmDialog over the whole window. It names
/// only where the link leads: a whole address runs to thousands of characters.
pub(super) fn link_layer(s: &State, k: &Kit, view: [f32; 2], reduced: bool) -> Vec<El> {
    let Some((widget, url)) = pending_link(s) else {
        return Vec::new();
    };
    let title = tr("在浏览器中打开此链接？");
    let leads = destination(url);
    let link = url.to_owned();
    let cancel = widget.map(str::to_owned);
    let (confirm, dismiss) = (cancel.clone(), cancel.clone());
    super::confirm_dialog::Confirm::ask(
        k,
        (&title, &leads, &tr("打开")),
        ("content-link-cancel", "content-link-open"),
        (false, false, false),
    )
    .layer(
        (s, k, &leads),
        (
            "content-link-shade",
            "content-link-confirmation",
            "content-link",
        ),
        (view, reduced),
        move |s| {
            take_link(s, cancel.as_deref());
        },
        move |s| {
            if take_link(s, confirm.as_deref()).as_deref() == Some(link.as_str()) {
                s.dispatch(Action::OpenUrl(link.clone()));
            }
        },
        move |s: &mut State| {
            take_link(s, dismiss.as_deref());
        },
    )
}

/// True when any modal, overlay, or delete confirmation sits above the Mail WebView slot so
/// both layout-time placement and desktop poll keep the native pane occluded consistently.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub(crate) fn mail_covered(s: &State) -> bool {
    let card = s.panel.as_deref() == Some(super::mail::CARD);
    (s.panel.is_some() && !card)
        || (s.stage.open.is_some() && !s.popouts.has_stage())
        || super::space::confirming_delete(s)
        || s.connector_widgets.notion.deleting
        || super::island_dock::covers_content(s)
        || s.mail.confirming()
        || pending_link(s).is_some()
}

#[cfg_attr(any(target_os = "ios", target_os = "android"), allow(unused_variables))]
fn slot(s: &State, k: &Kit, widget: Option<&str>) -> El {
    let slot = el().key("content-slot").w_full().grow(1.0).min_h(0.0);
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    let slot = {
        let dark = k.dark;
        let font_size = s.font_size;
        let id = widget.map(str::to_owned);
        slot.on_drawn_layout_tx(move |s: &mut State, rect, tx| {
            let mut needs_poll = false;
            if let Some(id) = id.as_deref() {
                // Only a mail letter's HTML still uses the restricted child view.
                if !s.fixture && super::island_dock::mail_visible(s, id) {
                    // A card's letter is drawn over the dock, so the dock does not clip it.
                    let card = s.panel.as_deref() == Some(super::mail::CARD);
                    let covered = mail_covered(s);
                    let rect = if card {
                        rect
                    } else {
                        super::island_dock::clip_content(s, id, rect)
                    };
                    needs_poll = crate::desktop::content::place(rect, dark, font_size, covered);
                }
            } else {
                let pending = crate::desktop::content::place(
                    rect,
                    dark,
                    font_size,
                    super::island_dock::covers_content(s),
                );
                needs_poll = !s.fixture && pending;
            }
            if needs_poll {
                tx.request_poll();
                tx.wake_after(std::time::Duration::ZERO);
            }
            tx.live_only();
        })
    };
    slot
}

pub(super) fn mail(s: &State, k: &Kit, id: &str) -> El {
    // The native body covers Rune overlays. Keep the actions in their own row above it.
    let mut actions = row().w_full().center_y();
    if !s.selection_bar.is_empty() {
        actions = actions.h(36.0);
        if let Some(words) = s
            .island_dock
            .feedback
            .get(id)
            .and_then(|f| f.mail_selection.as_deref())
            && let Some(bar) = super::selection_bar::bar(s, k, words, None, Vec::new())
        {
            actions = actions.child(bar);
        }
    }
    col()
        .key("mail-html-preview")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(actions)
        .child(slot(s, k, Some(id)))
        .child(feedback(s, k, Some(id)))
}

#[cfg(test)]
mod tests {
    use super::{State, feedback, mail, tr};

    #[test]
    fn a_failed_open_reads_as_an_error_and_progress_does_not() {
        for (status, failed) in [
            (tr("正在读取…"), false),
            ("正在打开文件…".into(), false),
            ("后台尚未连接，暂时无法打开内容。".into(), true),
        ] {
            let mut rt = rune::Runtime::new(
                State {
                    content_status: Some(status),
                    ..State::default()
                },
                |s, _| feedback(s, &crate::theme::kit(false), None),
                (400.0, 200.0),
                rune::Env::new(false, 1.0),
            );
            rt.frame(0.0);
            assert_eq!(rt.elements().iter().any(|e| e.role == "alert"), failed);
        }
    }

    #[test]
    fn a_widget_pane_s_header_keys_grow_for_a_finger_on_a_phone() {
        // Refresh moves into More on narrow surfaces. Editing and repository choices stay there.
        let panes = [
            (
                crate::fixtures::phone_widgets as fn(&mut State),
                "fixture-widget",
                &["refresh", "more", "minimize"][..],
            ),
            (
                |s| {
                    crate::fixtures::github_widget(s);
                    // As phone_widgets: no chat open, the pane alone in the dock.
                    s.selected = None;
                    s.island_dock.layout.columns = vec![vec!["fixture-github".into()]];
                },
                "fixture-github",
                &["refresh", "more", "minimize"],
            ),
        ];
        for (fixture, id, keys) in panes {
            for (size, side) in [((390.0, 844.0), 32.0), ((1180.0, 800.0), 28.0)] {
                let mut s = State::default();
                fixture(&mut s);
                let mut rt =
                    rune::Runtime::new(s, crate::view::view, size, rune::Env::new(false, 1.0));
                rt.frame(0.0);
                rt.settle_all();
                rt.frame(0.0);
                let elements = rt.elements();
                for key in keys {
                    let tucked = !matches!(*key, "more" | "minimize");
                    let key = format!("island-{key}-{id}");
                    if tucked {
                        assert!(rt.find(&key).is_none(), "{key} at {size:?}");
                        continue;
                    }
                    let rect = elements
                        .iter()
                        .find(|e| e.key.as_deref() == Some(key.as_str()))
                        .unwrap_or_else(|| panic!("missing {key} at {size:?}"))
                        .rect;
                    assert_eq!(rect[2], side, "{key} at {size:?}");
                }
                assert!(rt.find(&format!("island-delete-{id}")).is_none());
                assert!(rt.find(&format!("island-edit-{id}")).is_none());
                assert!(rt.find(&format!("island-repositories-{id}")).is_none());
                let (x, y) = rt.find(&format!("island-more-{id}")).unwrap();
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                rt.frame(0.);
                rt.settle_all();
                rt.frame(0.);
                assert!(
                    rt.find(&format!("island-refresh-{id}")).is_some(),
                    "{id} at {size:?}"
                );
                assert!(rt.find("island-delete").is_some(), "{id} at {size:?}");
                let key = if id == "fixture-widget" {
                    "island-ask"
                } else {
                    "island-repositories-fixture-github"
                };
                assert!(rt.find(key).is_some(), "{id} at {size:?}");
            }
        }
    }

    #[test]
    fn html_mail_selection_uses_the_existing_copy_bar_and_clears_when_collapsed() {
        let mut rt = rune::Runtime::new(
            State {
                fixture: true,
                selection_bar: vec!["copy".into()],
                ..State::default()
            },
            |state, _| {
                let k = crate::theme::with_system(state, false);
                mail(state, &k, "inbox")
            },
            (400.0, 340.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("selection-copy").is_none());
        rt.update(|s, _| {
            s.island_dock
                .feedback
                .entry("inbox".into())
                .or_default()
                .mail_selection = Some("select these words".into());
        });
        rt.frame(0.0);
        assert!(rt.find("selection-copy").is_some());
        rt.update(|s, _| {
            s.island_dock
                .feedback
                .get_mut("inbox")
                .unwrap()
                .mail_selection = None;
        });
        rt.frame(0.0);
        assert!(rt.find("selection-copy").is_none());
    }

    #[test]
    fn clipped_file_title_keeps_its_full_name() {
        let name = format!("{}-summary.pdf", "quarterly-".repeat(12));
        let mut rt = rune::Runtime::new(
            State {
                fixture: true,
                content: Some(super::Request::SpaceFile {
                    path: name.clone(),
                    name: name.clone(),
                }),
                ..State::default()
            },
            |s, _| super::panel(s, &crate::theme::kit(false)),
            (375.0, 520.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let title = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("content-title"))
            .unwrap();
        assert!(title.text_cut);
        assert_eq!(title.help.as_deref(), Some(name.as_str()));
    }

    #[test]
    fn space_file_preview_shows_download_button_and_dispatches_download_space_file() {
        use super::{Action, DownloadTarget, Request, download_of, panel};
        let request = Request::SpaceFile {
            path: "reports/q4-summary.pdf".into(),
            name: "q4-summary.pdf".into(),
        };
        assert!(matches!(
            download_of(&request),
            Some(("q4-summary.pdf", Action::Download(DownloadTarget::Space { path, name })))
                if path == "reports/q4-summary.pdf" && name == "q4-summary.pdf"
        ));

        let mut rt = rune::Runtime::new(
            State {
                fixture: true,
                ready: true,
                panel: Some("content".into()),
                content: Some(request),
                ..State::default()
            },
            |state, _| {
                let k = crate::theme::with_system(state, false);
                panel(state, &k)
            },
            (720.0, 520.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let (x, y) = rt
            .find("content-download")
            .expect("missing content-download");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(matches!(
            rt.state.actions.as_slice(),
            [Action::Download(DownloadTarget::Space { path, name })]
                if path == "reports/q4-summary.pdf" && name == "q4-summary.pdf"
        ));
    }

    #[test]
    fn a_link_is_named_by_where_it_leads_and_nothing_else() {
        let leads = super::destination;
        assert_eq!(
            leads("https://user.example.com:8443/a?b=c#d"),
            "user.example.com"
        );
        // A name in another script shows as it resolves, not as it was drawn.
        assert_eq!(leads("https://例え.jp/"), "xn--r8jz45g.jp");
        assert_eq!(
            leads("mailto:someone@example.com?subject=hi"),
            "someone@example.com"
        );
        let long = leads(&format!("mailto:{}", "a".repeat(300)));
        assert_eq!(long.chars().count(), 254);
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn mail_covered_tracks_stage_delete_modals_confirm_and_pending_link() {
        let mut s = State::default();
        assert!(!super::mail_covered(&s));

        s.panel = Some(crate::view::mail::CARD.into());
        assert!(
            !super::mail_covered(&s),
            "mail card itself does not cover mail"
        );

        s.panel = Some("settings".into());
        assert!(super::mail_covered(&s), "other panels cover mail");
        s.panel = None;

        s.stage.open = Some("company");
        assert!(super::mail_covered(&s), "stage card covers mail");
        s.stage.open = None;

        s.space.deleting = Some(serde_json::json!({"path": "doc-1"}));
        assert!(super::mail_covered(&s), "space delete dialog covers mail");
        s.space.deleting = None;

        s.connector_widgets.notion.deleting = true;
        assert!(super::mail_covered(&s), "notion delete dialog covers mail");
        s.connector_widgets.notion.deleting = false;

        assert!(!super::mail_covered(&s));
    }
}
