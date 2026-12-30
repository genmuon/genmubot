//! The owner's mailbox UI. Content, credentials, mail writes and chat uploads each
//! retain their own boundary; no embedded email document can invoke these callbacks.
use super::checkbox::Checkbox;
use super::copy;
use crate::theme::{FocusHalo as _, tr};
use crate::{content_host::ContentSpec, desktop::content::Request};
use crate::{
    mail_operations::*,
    model::{Action, State},
};
use genmubot_client_core::i18n::t;
use rune::{El, Phase, col, el, row, text};
use rune_kit::{ButtonVariant, ControlSize, Kit, TextInput};
use serde_json::json;

mod context;
use context::View;

mod compose;
mod confirm;
mod list;
mod reader;
mod settings;
mod sign_in;

pub(super) use compose::drop_into_draft;
use compose::{FootTool, address_label_width, compose, compose_tools, foot_row};
pub(crate) use compose::{prepare_take_letter, take_rejected_letter};
use confirm::reconcile_transfer;
pub(super) use confirm::{confirm_layer, dismiss_confirm, to_chat, to_scope, widget_question};
pub(super) use list::{FOLDERS_MENU, folder_menu_items, folders_anchor, folders_menu, menu_items};
use list::{TAB_ROLES, list, list_tools, quote_mails_to_chat, star_button};
#[cfg(test)]
use list::{folder_title, other_folders, tab_folders};
pub(super) use reader::{chat_letter, clear_cache, split_quote, when};
use reader::{letter, letter_tools};
use settings::{close_settings_account, settings_body};
use sign_in::{begin_relogin, logo, provider_of, sign_in};

fn note(line: impl rune::el::IntoTextStr, k: &Kit) -> El {
    copy(line, k).color(k.c.text_muted)
}
fn group(k: &Kit) -> El {
    crate::theme::card(k).gap(8.0).padding(12.0)
}
const LAST_LETTER_PREFIX: &str = "mail-last-letter-";

fn btn(
    view: &View<'_>,
    key: impl rune::memo::IntoMemoKey,
    label: &str,
    disabled: bool,
    k: &Kit,
    action: impl Fn(&mut State) + 'static,
) -> El {
    crate::theme::Button::new(tr(label))
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Neutral)
        .disabled(disabled)
        .on_press(view.action(action))
        .build_beside_chat(view, k)
        .key(key)
}

fn compact_btn(
    view: &View<'_>,
    key: impl rune::memo::IntoMemoKey,
    label: &str,
    disabled: bool,
    k: &Kit,
    action: impl Fn(&mut State) + 'static,
) -> El {
    crate::theme::Button::new(tr(label))
        .compact()
        .variant(ButtonVariant::Neutral)
        .disabled(disabled)
        .on_press(view.action(action))
        .build_beside_chat(view, k)
        .key(key)
}
fn action_result(s: &mut State, result: Result<(), String>) {
    if let Err(error) = result {
        s.mail.error = Some(error);
    }
}
fn selected_ids(s: &State) -> Vec<String> {
    s.mail
        .mailbox()
        .map(|b| b.selected.iter().cloned().collect())
        .unwrap_or_default()
}
fn letter_ids(s: &State) -> Vec<String> {
    s.mail
        .mailbox()
        .and_then(|b| b.letter.as_ref())
        .map(|l| vec![l.id.clone()])
        .unwrap_or_default()
}
fn invoke(s: &mut State, run: impl FnOnce(Scope) -> MailAction) {
    if let Some(scope) = s.mail.scope() {
        s.mail.enqueue(run(scope));
    }
}

pub(super) fn open_settings(s: &mut State) {
    s.mail.settings_page = true;
    if s.mail.busy {
        return;
    }
    close_settings_account(s);
    let mut accounts = s.islands.iter().filter(|island| island["kind"] == "mail");
    if let Some(id) = accounts.next().and_then(|island| island["id"].as_str())
        && accounts.next().is_none()
    {
        s.mail.activate(Some(id.to_owned()));
        s.mail.settings_page = true;
        s.mail.open(id.to_owned());
    }
}

pub(super) fn settings_panel(state: &State, k: &Kit) -> El {
    let fallback = MailUi::default();
    settings_body(
        &View::new(state, state.mail.current.clone(), true, &fallback),
        k,
    )
}

/// The sheet a letter or a draft opens in, over the window: the docked widget keeps the list.
pub const CARD: &str = "mail-card";

pub(crate) fn open_card(s: &mut State) {
    s.mail.sync_compose_format();
    s.mail.card = s.mail.current.clone();
    crate::view::popout::show(s, CARD);
}

/// The card stays while its letter or draft is on its way or open; sent, deleted or gone, it
/// closes, and the widget's list shows what happened.
pub(crate) fn card_done(s: &State) -> bool {
    let Some(id) = s.mail.card.as_deref() else {
        return true;
    };
    if !s
        .islands
        .iter()
        .any(|item| item["id"] == id && item["kind"] == "mail")
    {
        return true;
    }
    let Some(ui) = s.mail.ui_for(id) else {
        return true;
    };
    let writing = ui.writing && s.mail.drafts.contains_key(id);
    let reading = s.mail.boxes.get(id).is_some_and(|b| b.letter.is_some());
    !(writing || reading || s.mail.busy_for(id) || ui.error.is_some())
}

pub(crate) fn close_card(s: &mut State) {
    let busy = s
        .mail
        .card
        .as_deref()
        .map_or(s.mail.busy, |id| s.mail.busy_for(id));
    if busy {
        return;
    }
    if let Some(id) = s.mail.card.take() {
        s.edits.remove(&format!("{LAST_LETTER_PREFIX}{id}"));
        s.mail.activate(Some(id));
    }
    back(s);
    s.mail.hide();
    s.panel = None;
}

const CARD_SIDE: f32 = 20.0;

fn composing(s: &View<'_>) -> bool {
    !s.docked && signed_in(s) && s.mail.writing && s.mail.compose().is_some()
}

pub(crate) fn card(state: &State, k: &Kit, _width: f32) -> El {
    let fallback = MailUi::default();
    let view = View::new(state, state.mail.card.clone(), false, &fallback);
    let id = state.mail.card.clone().unwrap_or_default();
    let body = panel_body(&view, k)
        .px(CARD_SIDE)
        .pt(10.0)
        .pb(if composing(&view) { 4.0 } else { 10.0 })
        .grow(1.0)
        .min_h(0.0);
    // A native HTML message scrolls its own page. Plain text scrolls with the envelope.
    let body = if html_request(state, &id).is_some() {
        body
    } else {
        super::parts::bare_dialog_scroll(
            k,
            body.scroll(rune::ScrollSpec {
                stick_bottom: false,
            }),
        )
    };
    let owner = state.mail.card.clone();
    col()
        .key("mail-card")
        .w_full()
        .h_full()
        .min_h(0.0)
        // Files dropped on the card while writing go with the letter.
        .on_drop_files(move |s: &mut State, files, _| {
            s.mail.activate(owner.clone());
            s.mail.attach(files.to_vec());
        })
        .child(head(&view, k, &id))
        .child(body)
        .children(foot(&view, k))
}

pub(super) fn widget(state: &State, k: &Kit, id: &str, [width, height]: [f32; 2]) -> El {
    let fallback = MailUi::default();
    let mut view = View::new(state, Some(id.to_owned()), false, &fallback);
    view.docked = true;
    let header = head(&view, k, id);
    let island = id.to_owned();
    const SIDE: f32 = 12.0;
    let mut tools = signed_in(&view).then(|| {
        let tools = list_tools(&view, k, width - 2.0 * SIDE).px(SIDE).pt(4.0);
        super::island_dock::glance::toolbar(state, id, tools)
    });
    // Multi-select can grow the header to several rows. Keep the whole pane scrollable then,
    // and when the user stacks the mailbox in a very short space.
    let pinned = height >= 260.0 && view.mail.mailbox().is_some_and(|b| !b.selecting);
    let fixed = if pinned { tools.take() } else { None };
    let gap = if fixed.is_some() { 8.0 } else { 4.0 };
    let body = col()
        .grow(1.0)
        .min_h(0.0)
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .on_drawn_layout_tx(move |s: &mut State, [_, y, _, h], tx| {
            s.mail_bottoms.insert(island.clone(), y + h);
            tx.live_only();
        })
        .children(tools)
        .child(panel_body(&view, k).px(SIDE).pt(gap).pb(12.0));
    let body = super::parts::bare_scrollbar(k, body);
    let body = if fixed.is_some() {
        super::island_dock::glance::list_arrival(state, id, body)
    } else {
        body
    };
    let target = id.to_owned();
    let scope = view.mail.scope();
    col()
        .key(format!("mail-widget-{id}"))
        .on_drop_files(move |s: &mut State, files, _| {
            if scope
                .as_ref()
                .is_some_and(|scope| s.mail.matches_account(scope))
            {
                drop_into_draft(s, &target, |mail| mail.attach(files.to_vec()));
            }
        })
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(header)
        .children(fixed)
        .child(body)
}

/// Only these have an embedded browser to lay a letter out in; phones and Linux read its words.
pub(crate) const PAGES: bool = cfg!(any(target_os = "macos", target_os = "windows"));

/// The open letter's page, for the card it is open in.
pub(crate) fn html_request(state: &State, id: &str) -> Option<Request> {
    if state.panel.as_deref() != Some(CARD) || state.mail.card.as_deref() != Some(id) {
        return None;
    }
    let b = state.mail.boxes.get(id)?;
    let ui = state.mail.ui_for(id)?;
    let letter = b.letter.as_ref().filter(|letter| letter.html && PAGES)?;
    if ui.writing || ui.confirmation.is_some() || b.relogin {
        return None;
    }
    Some(Request::Page(ContentSpec::Mail {
        island: id.to_owned(),
        letter: letter.id.clone(),
        folder: b.folder.clone(),
        address: b.status.as_ref()?.address.clone()?,
    }))
}

fn island_name(s: &State, id: &str) -> String {
    s.islands
        .iter()
        .find(|island| island["id"] == id)
        .and_then(super::connector_widget::name)
        .unwrap_or_else(|| tr("邮箱"))
}

/// IconButton sm: a 28pt key, dimmed and inert while `disabled`.
fn tool(
    view: &View<'_>,
    key: impl Into<String>,
    label: &str,
    glyph: &'static rune::Icon,
    disabled: bool,
    k: &Kit,
    action: impl Fn(&mut State) + 'static,
) -> El {
    tool_corner(
        view,
        key,
        label,
        glyph,
        crate::theme::radius::MD,
        disabled,
        k,
        action,
    )
}

#[allow(clippy::too_many_arguments)]
fn tool_corner(
    view: &View<'_>,
    key: impl Into<String>,
    label: &str,
    glyph: &'static rune::Icon,
    corner: f32,
    disabled: bool,
    k: &Kit,
    action: impl Fn(&mut State) + 'static,
) -> El {
    let words = tr(label);
    super::icon_key::icon_key_corner(
        key,
        words.clone(),
        glyph,
        if view.docked {
            super::island_dock::key_size(view, view.mail.current.as_deref().unwrap_or_default())
        } else {
            28.0
        },
        corner,
        k,
        super::icon_key::Look::default().disabled(disabled),
        view.action(action),
    )
    .help(words)
}

/// Button primary block: the screen's one main action, its glyph before the words.
fn primary(
    view: &View<'_>,
    key: &str,
    label: &str,
    glyph: Option<&'static rune::Icon>,
    disabled: bool,
    k: &Kit,
    action: impl Fn(&mut State) + 'static,
) -> El {
    let words = tr(label);
    let mut button = crate::theme::Button::new(words.clone())
        .variant(ButtonVariant::Submit)
        .disabled(disabled)
        .on_press(view.action(action));
    if let Some(glyph) = glyph {
        button = button.label_with(move |style, color| {
            row()
                .gap(6.0)
                .center_y()
                .child(rune::icon(glyph, 16.0).color(color).a11y_hidden())
                .child(text(words).font(style).color(color).max_lines(1))
        });
    }
    button.build_beside_chat(view, k).key(key).grow(1.0)
}

/// TextLink, which a busy mailbox switches off.
fn text_link(
    view: &View<'_>,
    key: &str,
    label: String,
    disabled: bool,
    k: &Kit,
    action: impl Fn(&mut State, &mut rune::Tx) + 'static,
) -> El {
    let ink = k.c.text_accent;
    let link = super::link_capsule(k, key, &label, ink, None);
    let link = super::conversation::goes_on_typing(view, link);
    if disabled {
        link.focusable(false)
            .disabled(true)
            .hover(ink.alpha(0.07))
            .opacity(0.45)
    } else {
        link.on_press(view.tx(action))
    }
}

/// Non-interactive list row layout (no misleading hover fill on static headers or status rows).
fn list_line_static(min_h: f32, leading: Option<El>, title: El, subtitle: Option<El>) -> El {
    let words = match subtitle {
        Some(words) => row()
            .grow(1.0)
            .min_w(0.0)
            .gap(8.0)
            .center_y()
            .child(title.grow(1.0).shrink().min_w(0.0))
            .child(words),
        None => title.grow(1.0).min_w(0.0),
    };
    row()
        .w_full()
        .min_h(min_h)
        .py(if min_h > 40.0 { 4.0 } else { 2.0 })
        .gap(8.0)
        .center_y()
        .children(leading)
        .child(words)
        .radius(0.0)
}

/// ListRow sm/md: leading, a title, trailing; no side inset inside a divided list.
fn list_line(k: &Kit, min_h: f32, leading: Option<El>, title: El) -> El {
    list_line_static(min_h, leading, title, None).hover(crate::theme::hover_fill(k))
}

fn row_title(words: impl Into<String>, k: &Kit, strong: bool) -> El {
    text(words.into())
        .font(crate::theme::font(
            k,
            13.0,
            if strong { 600.0 } else { 500.0 },
        ))
        .color(k.c.text_base)
        .max_lines(1)
}

fn row_subtitle(words: impl Into<String>, k: &Kit, strong: bool) -> El {
    text(words.into())
        .font(crate::theme::font(
            k,
            12.0,
            if strong { 600.0 } else { 400.0 },
        ))
        .color(if strong {
            k.c.text_base
        } else {
            k.c.text_muted
        })
        .max_lines(1)
}

fn small(words: impl Into<String>, k: &Kit) -> El {
    text(words.into())
        .font(crate::theme::font(k, 12.0, 400.0))
        .color(k.c.text_muted)
        .max_lines(1)
}

/// The name in a From or To, without its `<address>`.
pub(super) fn display_name(raw: &str) -> String {
    let name = raw.split('<').next().unwrap_or("").trim().trim_matches('"');
    if name.is_empty() {
        raw.trim_matches(['<', '>', ' ']).to_owned()
    } else {
        name.to_owned()
    }
}

/// The attachment's format at a glance, using Space's shared vector file-type marks.
fn file_mark(name: &str, k: &Kit) -> El {
    super::space::marks::mark("", name).el(24.0, k)
}

fn size_label(bytes: u64) -> String {
    if bytes < 1024 * 1024 {
        format!("{} KB", bytes.div_ceil(1024).max(1))
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn back(s: &mut State) {
    s.mail.leave_draft();
    if let Some(b) = s.mail.mailbox_mut() {
        b.letter = None;
    }
    s.mail.error = None;
    s.mail.notice = None;
}

fn signed_in(s: &View<'_>) -> bool {
    s.mail.mailbox().is_some_and(|b| {
        !b.relogin
            && b.status
                .as_ref()
                .is_some_and(|status| status.address.is_some())
    })
}

fn assistant(s: &mut State) {
    if let Some(scope) = s.mail.scope() {
        if s.mail
            .mailbox()
            .and_then(|b| b.status.as_ref())
            .is_some_and(|status| status.bot.is_some())
        {
            if let Some(id) = s.mail.current.as_deref() {
                super::island_dock::show_workbench(s, id);
            }
            s.mail.enqueue(MailAction::ReadAssistant(scope));
        } else {
            s.mail.question_from_header = true;
            s.mail.confirmation = Some(Confirmation::MakeBot(scope));
        }
    }
}

/// Asks before a mailbox goes, open or not. The question names the account, so it is read when
/// nothing here knows it yet.
pub(super) fn delete_mailbox(state: &mut State, id: &str) {
    let bind = View::new(state, Some(id.to_owned()), false, &MailUi::default())
        .action(|s: &mut State| s.mail.error = None);
    bind(state);
    let unknown = state
        .mail
        .boxes
        .entry(id.to_owned())
        .or_default()
        .status
        .is_none();
    if let Some(scope) = state.mail.scope() {
        if unknown {
            state.mail.enqueue(MailAction::ReadStatus(scope.clone()));
        }
        state.mail.question_from_header = super::island_dock::menu_widget(state) == Some(id);
        state.mail.confirmation = Some(Confirmation::DeleteMailbox(scope));
    }
}

pub(super) fn header_menu(
    state: &State,
    id: &str,
    controls: super::menu::Menu,
) -> super::menu::Menu {
    let fallback = MailUi::default();
    let s = View::new(state, Some(id.to_owned()), false, &fallback);
    let blocked = s.mail.busy || !s.ready || s.mail.session.is_none();
    let pick = |action: fn(&mut State)| {
        s.action(move |s| {
            super::panels::close(s);
            action(s);
        })
    };
    let menu = super::menu::Menu::new(200.);
    if signed_in(&s) {
        menu.item("mail-refresh", tr("刷新"), pick(|s| s.mail.refresh()))
            .icon(&super::icons::REFRESH)
            .disabled(blocked)
            .item("mail-assistant", tr("邮件助手"), pick(assistant))
            .disabled(blocked)
            .group(controls)
    } else {
        controls
    }
}

fn card_header_key_size() -> f32 {
    if super::quota::PHONE { 36.0 } else { 28.0 }
}

#[allow(clippy::too_many_arguments)]
fn card_header_tool(
    view: &View<'_>,
    key: &'static str,
    label: &str,
    glyph: &'static rune::Icon,
    disabled: bool,
    help: Option<String>,
    k: &Kit,
    action: impl Fn(&mut State) + 'static,
) -> El {
    let words = tr(label);
    let tip = help.unwrap_or_else(|| words.clone());
    crate::view::conversation::goes_on_typing(
        view,
        super::icon_key::icon_key_corner(
            key,
            words,
            glyph,
            card_header_key_size(),
            crate::theme::radius::MD,
            k,
            super::icon_key::Look::default().disabled(disabled),
            view.action(action),
        )
        .help(tip),
    )
}

/// What is chosen, for the title row, and what to do with it, for the row under it.
fn selection_header(s: &View<'_>, k: &Kit, b: &Mailbox) -> (El, El) {
    let blocked = s.mail.busy || !s.ready || s.mail.session.is_none();
    let none = blocked || b.selected.is_empty();
    let visible_ids: Vec<String> = b
        .page()
        .map(|page| {
            page.list
                .iter()
                .filter(|item| b.filter != Filter::Starred || item.flagged == Some(true))
                .map(|item| item.id.clone())
                .collect()
        })
        .unwrap_or_default();
    let count = b.selected.len();
    let all_selected =
        !visible_ids.is_empty() && visible_ids.iter().all(|id| b.selected.contains(id));
    let select_label = tr(if all_selected {
        "取消全选"
    } else {
        "全选"
    });
    let toggle_ids = visible_ids.clone();
    let select_all = super::conversation::goes_on_typing(
        s,
        Checkbox::new(all_selected)
            .mixed(count > 0 && !all_selected)
            .label(select_label.clone())
            .hide_label()
            .disabled(visible_ids.is_empty() || blocked)
            .on_toggle(s.action(move |s| {
                if let Some(b) = s.mail.mailbox_mut() {
                    if all_selected {
                        b.selected.clear();
                    } else {
                        for id in &toggle_ids {
                            b.selected.insert(id.clone());
                        }
                    }
                }
            }))
            .build(k),
    )
    .key("mail-select-all")
    .cursor(rune::Cursor::Default)
    .help(select_label);
    let summary = row()
        .key("mail-selection-bar")
        .grow(1.0)
        .min_w(104.0)
        .gap(4.0)
        .center_y()
        .child(tool(
            s,
            "mail-select-cancel",
            "取消",
            &super::icons::X,
            false,
            k,
            |s| {
                if let Some(b) = s.mail.mailbox_mut() {
                    b.selecting = false;
                    b.selected.clear();
                }
            },
        ))
        .child(select_all)
        .child(
            text(t("已选 {0} 封", &[&count.to_string()]))
                .key("mail-selected-count")
                .font(crate::theme::tnum(crate::theme::font(k, 13.0, 600.0)))
                .color(k.c.text_base)
                .max_lines(1)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
    let all_starred = !b.selected.is_empty()
        && b.selected
            .iter()
            .all(|selected_id| b.is_flagged(selected_id));
    let role = b.role();
    let archive_folder = b
        .named("archive")
        .filter(|_| role != Some("archive"))
        .map(str::to_owned);
    let mut actions = row()
        .gap(2.0)
        .center_y()
        .flex_wrap()
        .child(tool(
            s,
            "mail-mark-true",
            "标为已读",
            &super::icons::CHECK,
            none,
            k,
            |s| {
                let ids = selected_ids(s);
                invoke(s, |scope| MailAction::Mark {
                    scope,
                    ids,
                    seen: Some(true),
                    flagged: None,
                });
            },
        ))
        .child(tool(
            s,
            "mail-mark-false",
            "标为未读",
            &super::panels::icons::MAIL,
            none,
            k,
            |s| {
                let ids = selected_ids(s);
                invoke(s, |scope| MailAction::Mark {
                    scope,
                    ids,
                    seen: Some(false),
                    flagged: None,
                });
            },
        ))
        .child(tool(
            s,
            "mail-mark-star",
            if all_starred {
                "取消标星"
            } else {
                "标星"
            },
            &super::icons::STAR,
            none,
            k,
            move |s| {
                let ids = selected_ids(s);
                invoke(s, |scope| MailAction::Mark {
                    scope,
                    ids,
                    seen: None,
                    flagged: Some(!all_starred),
                });
            },
        ));
    if let Some(archive) = archive_folder {
        actions = actions.child(tool(
            s,
            "mail-select-archive",
            "归档",
            &super::icons::ARCHIVE,
            none,
            k,
            move |s| {
                let ids = selected_ids(s);
                let to = archive.clone();
                invoke(s, |scope| MailAction::Move { scope, ids, to });
            },
        ));
    }
    if role == Some("junk") {
        actions = actions.child(tool(
            s,
            "mail-select-not-junk",
            "不是垃圾邮件",
            &super::icons::INBOX,
            none,
            k,
            |s| {
                let ids = selected_ids(s);
                invoke(s, |scope| MailAction::Move {
                    scope,
                    ids,
                    to: "INBOX".into(),
                });
            },
        ));
    } else if let Some(junk) = b.named("junk").map(str::to_owned) {
        actions = actions.child(tool(
            s,
            "mail-select-junk",
            "标为垃圾邮件",
            &super::icons::TRIANGLE_ALERT,
            none,
            k,
            move |s| {
                let ids = selected_ids(s);
                let to = junk.clone();
                invoke(s, |scope| MailAction::Move { scope, ids, to });
            },
        ));
    }
    actions = actions
        .child(tool(
            s,
            "mail-delete",
            if b.permanent_delete() {
                "彻底删除"
            } else {
                "删除"
            },
            &super::icons::TRASH_2,
            none,
            k,
            |s| {
                let result = s.mail.request_delete(selected_ids(s));
                action_result(s, result);
            },
        ))
        .child(tool(
            s,
            "mail-select-to-chat",
            "引用到对话",
            &super::icons::QUOTE_TEXT,
            none,
            k,
            |s| {
                let ids = selected_ids(s);
                if let Some(island) = s.mail.current.clone() {
                    quote_mails_to_chat(s, &island, &ids);
                }
                if let Some(b) = s.mail.mailbox_mut() {
                    b.selecting = false;
                    b.selected.clear();
                }
            },
        ));
    (summary, actions)
}

fn head(s: &View<'_>, k: &Kit, id: &str) -> El {
    let blocked = s.mail.busy || !s.ready || s.mail.session.is_none();
    let name = island_name(s, id);
    let name = name.as_str();
    if !s.docked {
        let bar = super::reader::bar("mail-widget-header").px(CARD_SIDE);
        let mut bar = if composing(s) {
            let address = s
                .mail
                .mailbox()
                .and_then(|b| b.status.as_ref()?.address.as_deref())
                .unwrap_or_default();
            let title = tr("写邮件");
            bar.gap(10.0)
                .label(title.clone())
                .child(
                    text(title)
                        .key("mail-card-title")
                        .role("heading")
                        .font(crate::theme::reading_title_font(s, k))
                        .color(k.c.text_base)
                        .min_w(crate::theme::line(k, 60.0))
                        .shrink()
                        .truncate(),
                )
                .child(
                    row()
                        .key("mail-from-account")
                        .min_w(62.0)
                        // The address gives way almost wholly before the title loses a letter.
                        .shrink_by(1000.0)
                        .center_y()
                        .gap(6.0)
                        .px(9.0)
                        .min_h(28.0)
                        .fill(crate::theme::tint(k))
                        .radius(crate::theme::radius::PILL)
                        .help(address.to_owned())
                        .child(logo(
                            provider_of(address, s.mail.mailbox().is_some_and(Mailbox::pop)),
                            k,
                        ))
                        .child(
                            text(address.to_owned())
                                .font(crate::theme::font(k, 12.0, 500.0))
                                .color(k.c.text_accent)
                                .max_lines(1)
                                .min_w(0.0)
                                .shrink(),
                        ),
                )
                .child(el().grow(1.0))
        } else {
            bar.label(name.to_owned()).child(super::reader::title(
                s,
                k,
                "mail-card-title",
                name.to_owned(),
            ))
        };
        if !composing(s)
            && signed_in(s)
            && let Some(b) = s.mail.mailbox()
            && let Some(l) = b.letter.as_ref()
        {
            if !b.pop() {
                let role = b.role();
                if let Some(archive) = b
                    .named("archive")
                    .filter(|_| role != Some("archive"))
                    .map(str::to_owned)
                {
                    bar = bar.child(card_header_tool(
                        s,
                        "mail-archive",
                        "归档",
                        &super::icons::ARCHIVE,
                        blocked,
                        None,
                        k,
                        move |s| {
                            let ids = letter_ids(s);
                            let to = archive.clone();
                            invoke(s, |scope| MailAction::Move { scope, ids, to });
                        },
                    ));
                }
                if role == Some("junk") {
                    bar = bar.child(card_header_tool(
                        s,
                        "mail-not-junk",
                        "不是垃圾邮件",
                        &super::icons::INBOX,
                        blocked,
                        None,
                        k,
                        |s| {
                            let ids = letter_ids(s);
                            invoke(s, |scope| MailAction::Move {
                                scope,
                                ids,
                                to: "INBOX".into(),
                            });
                        },
                    ));
                } else if let Some(junk) = b.named("junk").map(str::to_owned) {
                    bar = bar.child(card_header_tool(
                        s,
                        "mail-junk",
                        "标为垃圾邮件",
                        &super::icons::TRIANGLE_ALERT,
                        blocked,
                        None,
                        k,
                        move |s| {
                            let ids = letter_ids(s);
                            let to = junk.clone();
                            invoke(s, |scope| MailAction::Move { scope, ids, to });
                        },
                    ));
                }
            }
            bar = bar.child(card_header_tool(
                s,
                "mail-delete",
                if b.permanent_delete() {
                    "彻底删除"
                } else {
                    "删除"
                },
                &super::icons::TRASH_2,
                blocked,
                None,
                k,
                |s| {
                    let result = s.mail.request_delete(letter_ids(s));
                    action_result(s, result);
                },
            ));
            if let Some(island) = s.mail.current.clone() {
                let reference = MailRef {
                    island,
                    folder: b.folder.clone(),
                    id: l.id.clone(),
                };
                let to_chat_help = if s.mail.transfer_needs_retry {
                    Some(tr("请先处理待重试的同步"))
                } else if s.attachment_scope().is_none() {
                    Some(tr("请先在左侧选择一个聊天对话"))
                } else if !s.attachments_ready() {
                    Some(tr("当前聊天暂不支持添加附件"))
                } else {
                    None
                };
                bar = bar.child(card_header_tool(
                    s,
                    "mail-to-chat",
                    "带到当前聊天",
                    &super::icons::PAPERCLIP,
                    blocked
                        || s.mail.transfer_needs_retry
                        || !s.attachments_ready()
                        || s.attachment_scope().is_none(),
                    to_chat_help,
                    k,
                    move |s| to_chat(s, reference.clone()),
                ));
            }
        }
        let bar = bar.child(card_header_tool(
            s,
            "mail-card-close",
            "关闭面板",
            &super::icons::X,
            s.mail.busy,
            None,
            k,
            close_card,
        ));
        return super::reader::head(k, bar);
    }
    if signed_in(s)
        && let Some(b) = s.mail.mailbox().filter(|b| b.selecting && !b.pop())
    {
        // The window keeps its menu, its minimize key and its handle while mail is chosen.
        let (summary, actions) = selection_header(s, k, b);
        let bar = super::island_dock::header_actions(
            s,
            k,
            id,
            "mail-widget-header",
            super::island_dock::header("mail-widget-header")
                .label(name.to_owned())
                .child(summary),
            None,
            "mail-minimize",
        );
        return col()
            .w_full()
            .child(bar)
            .child(actions.w_full().px(12.0).pb(4.0));
    }
    let mut head = super::island_dock::header("mail-widget-header")
        .label(name.to_owned())
        .children(super::island_dock::heading_mark(s, k, id))
        .child(
            text(name.to_owned())
                .role("heading")
                .font(crate::theme::font(k, 15.0, 600.0))
                .color(k.c.text_base)
                .help(name.to_owned())
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
    if signed_in(s) {
        head = head.child(tool(
            s,
            "mail-write",
            if s.mail.compose().is_some() {
                "继续草稿"
            } else {
                "写邮件"
            },
            &super::panels::icons::PENCIL,
            blocked,
            k,
            |s| {
                s.mail.start_compose();
                open_card(s);
            },
        ));
    }
    super::island_dock::header_actions(s, k, id, "mail-widget-header", head, None, "mail-minimize")
}

fn panel_body(s: &View<'_>, k: &Kit) -> El {
    // Docked, `widget` sizes this: it fills the pane around a page, or scrolls at full height.
    let mut body = col().w_full().gap(12.0).key("mail-workbench");
    if let Some(error) = &s.mail.error {
        body = body.child(super::notice::danger(k, error));
    }
    let Some(b) = s.mail.mailbox() else {
        return body.child(super::empty_note(k, "还没有邮箱"));
    };
    let Some(status) = b.status.as_ref() else {
        if s.mail.error.is_some() {
            return body.child(
                compact_btn(s, "mail-refresh", "重试", s.mail.busy, k, |s| {
                    s.mail.refresh()
                })
                .self_start(),
            );
        }
        return body.child(super::loading(k).key("mail-loading"));
    };
    if status.address.is_none() || b.relogin {
        return body.child(group(k).child(sign_in(s, k)));
    }
    let writing = composing(s);
    if !writing && let Some(notice) = &s.mail.notice {
        body = body.child(
            super::notice::success(k, genmubot_client_core::i18n::t_server(notice))
                .key("mail-notice"),
        );
    }
    if s.mail.transfer_needs_retry {
        let blocked = s.mail.busy || !s.ready || s.mail.session.is_none();
        body = body.child(reconcile_transfer(s, k, blocked));
    }
    if s.docked {
        body.child(list(s, k))
    } else if writing {
        compose(s, k, body)
    } else if b.letter.is_some() {
        body.child(letter(s, k))
    } else if s.mail.busy {
        body.child(super::loading(k).key("mail-loading"))
    } else if s.mail.error.is_some() {
        let retry_id = s
            .mail
            .current
            .as_deref()
            .and_then(|island| s.edits.get(&format!("{LAST_LETTER_PREFIX}{island}")))
            .map(|e| e.text.clone())
            .filter(|id| !id.is_empty());
        let blocked = s.mail.busy || !s.ready || s.mail.session.is_none();
        body.child(row().w_full().child(compact_btn(
            s,
            "mail-letter-retry",
            "重试",
            blocked,
            k,
            move |s| {
                s.mail.error = None;
                if let Some(id) = retry_id.clone() {
                    s.mail.read(id);
                } else {
                    s.mail.refresh();
                }
            },
        )))
    } else {
        body
    }
}

/// Reading and composing both keep their actions outside the scroll viewport.
fn foot(s: &View<'_>, k: &Kit) -> Option<El> {
    let b = s.mail.mailbox()?;
    if !signed_in(s) {
        return None;
    }
    let tools = if composing(s) {
        return Some(compose_tools(s, k).px(CARD_SIDE).pt(8.0).pb(14.0));
    } else if b.letter.is_some() {
        letter_tools(s, k)
    } else {
        return None;
    };
    Some(
        col().w_full().child(crate::theme::hairline(k)).child(
            col()
                .w_full()
                .px(CARD_SIDE)
                .pt(8.0)
                .pb(14.0)
                .child(tools.w_full()),
        ),
    )
}

/// The letter being carried: a small chip under the pointer, above everything else.
pub(crate) fn drag_chip(s: &State, k: &Kit, width: f32) -> impl Iterator<Item = El> {
    use super::island_dock::companions;
    let chip = (!companions::dragging(s))
        .then(|| chip(s, k, width))
        .flatten();
    companions::carried(s, k)
        .into_iter()
        .chain(chip.into_iter().flatten())
}

fn chip(s: &State, k: &Kit, width: f32) -> Option<[El; 2]> {
    let plain = |glyph| rune::icon(glyph, 15.0).color(k.c.icon_base);
    let ((point, subject), lead) = s
        .mail
        .drag_chip
        .as_ref()
        .map(|chip| (chip, plain(&super::panels::icons::MAIL)))
        .or_else(|| {
            let folder = s.mail.folder_drag.as_ref()?;
            Some((folder, plain(&super::panels::icons::FOLDER)))
        })
        .or_else(|| {
            let (chip, mark) = s.space.carried.as_ref()?;
            Some((chip, mark.el(16.0, k)))
        })
        .map(|(chip, lead)| (chip.clone(), lead))
        .or_else(|| {
            let (at, _, name) = s.bot_carried.as_ref()?;
            Some(((*at, name.clone()), plain(&super::icons::USER)))
        })?;
    Some(super::drag_preview(
        s,
        k,
        "mail-drag-chip",
        point,
        row()
            .gap(6.0)
            .h(28.0)
            .px(10.0)
            .max_w(width)
            .center_y()
            .radius(crate::theme::radius::PILL)
            .fill(crate::theme::cover_fill(s, k))
            .child(lead)
            .child(
                text(subject)
                    .font(crate::theme::font(k, 12.0, 500.0))
                    .color(k.c.text_base)
                    .wrap_anywhere()
                    .max_lines(1)
                    .min_w(0.0)
                    .shrink(),
            ),
    ))
}

#[cfg(test)]
mod tests;
