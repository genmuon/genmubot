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
fn action_result(s: &mut State, result: Result<(), String>) {
    if let Err(error) = result {
        s.mail.error = Some(error);
    }
}
fn ids(s: &State) -> Vec<String> {
    s.mail
        .mailbox()
        .map(|b| {
            if !b.selected.is_empty() {
                b.selected.iter().cloned().collect()
            } else {
                b.letter
                    .as_ref()
                    .map(|l| vec![l.id.clone()])
                    .unwrap_or_default()
            }
        })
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

fn close_settings_account(s: &mut State) {
    if let Some(b) = s.mail.mailbox_mut() {
        b.relogin = false;
    }
    s.mail.hide();
    s.mail.settings = false;
    s.mail.leave_draft();
    s.mail.login = LoginForm::default();
    s.mail.microsoft = None;
    s.mail.error = None;
    s.mail.notice = None;
    s.mail.activate(None);
    s.mail.settings_page = true;
}

pub(super) fn settings_panel(state: &State, k: &Kit) -> El {
    let fallback = MailUi::default();
    settings_body(
        &View::new(state, state.mail.current.clone(), true, &fallback),
        k,
    )
}

fn settings_body(s: &View<'_>, k: &Kit) -> El {
    let blocked = s.mail.busy || !s.ready || s.mail.session.is_none();
    let add = super::link_button(
        k,
        "mail-settings-add",
        &tr("添加邮箱"),
        &super::icons::PLUS,
        |s| {
            s.mail.enqueue(MailAction::CreateMailbox { settings: true });
        },
    );
    let mut body =
        col()
            .key("mail-settings-page")
            .w_full()
            .gap(5.0)
            .child(super::panels::heading_with(
                k,
                "账号",
                Some(if blocked {
                    add.disabled(true).opacity(0.45)
                } else {
                    add
                }),
            ));
    if let Some(error) = &s.mail.error {
        let mut alert = row()
            .w_full()
            .center_y()
            .gap(8.0)
            .child(super::notice::danger(k, error.as_str()).grow(1.0).w(0.0));
        if s.mail.current.is_some() {
            alert = alert.child(btn(s, "mail-settings-retry", "刷新", blocked, k, |s| {
                s.mail.refresh();
            }));
        }
        body = body.child(alert);
    }
    if let Some(notice) = &s.mail.notice {
        body = body.child(
            super::notice::success(k, genmubot_client_core::i18n::t_server(notice))
                .key("mail-settings-notice"),
        );
    }
    let mut has_accounts = false;
    for island in s.islands.iter().filter(|island| island["kind"] == "mail") {
        let Some(id) = island["id"].as_str() else {
            continue;
        };
        has_accounts = true;
        let title = super::connector_widget::name(island).unwrap_or_else(|| tr("邮箱"));
        let name = title.as_str();
        let status = s.mail.boxes.get(id).and_then(|b| b.status.as_ref());
        let address = status.and_then(|status| status.address.as_deref());
        let expanded = s.mail.current.as_deref() == Some(id);
        let key = format!("mail-settings-account-{id}");
        let id = id.to_owned();
        let heading = row()
            .key(key)
            .w_full()
            .min_h(36.0)
            .padding(6.0)
            .gap(8.0)
            .center_y()
            .radius(crate::theme::radius::SM)
            .hover(crate::theme::hover_fill(k))
            .focus_halo(k, crate::theme::radius::SM)
            .focusable(true)
            .role("button")
            .label(address.unwrap_or(name))
            .expanded(expanded)
            .disabled(blocked || s.mail.confirmation.is_some())
            .on_press(s.action(move |s: &mut State| {
                let opening = s.mail.current.as_ref() != Some(&id);
                close_settings_account(s);
                if opening {
                    s.mail.activate(Some(id.clone()));
                    s.mail.settings_page = true;
                    s.mail.open(id.clone());
                }
            }))
            .child(logo(
                address.map_or("imap", |address| {
                    provider_of(
                        address,
                        status.is_some_and(|status| status.protocol == "pop"),
                    )
                }),
                k,
            ))
            .child(copy(address.unwrap_or(name), k).grow(1.0).min_w(0.0))
            .child(note(
                match status {
                    Some(status) if status.address.is_some() => {
                        if status.protocol == "pop" {
                            "POP3".into()
                        } else {
                            "IMAP".into()
                        }
                    }
                    Some(_) => tr("未登录"),
                    None => String::new(),
                },
                k,
            ))
            .child(super::menu_chevron(expanded, 14.0).color(k.c.text_muted));
        let mut account = group(k).child(heading);
        if expanded {
            account = account.child(crate::theme::hairline(k));
            account = if let Some(b) = s.mail.mailbox().filter(|b| b.status.is_some()) {
                if address.is_none() || b.relogin {
                    account = account
                        .child(super::field::field(
                            k,
                            tr("邮箱挂件名"),
                            false,
                            copy(name, k),
                        ))
                        .child(sign_in(s, k));
                    if b.relogin && s.mail.microsoft.is_none() {
                        account = account.child(btn(
                            s,
                            "mail-relogin-cancel",
                            "取消",
                            blocked,
                            k,
                            cancel_relogin,
                        ));
                    }
                    account
                } else {
                    account.child(settings(s, k))
                }
            } else if s.mail.error.is_none() {
                account.child(super::loading(k))
            } else {
                account
            };
        }
        body = body.child(account);
    }
    if has_accounts {
        body
    } else {
        body.child(super::empty_state(
            s,
            k,
            &super::panels::icons::MAIL,
            &tr("还没有邮箱"),
            true,
        ))
    }
}

fn cancel_relogin(s: &mut State) {
    if let Some(b) = s.mail.mailbox_mut() {
        b.relogin = false;
    }
    s.mail.login = LoginForm::default();
    s.mail.microsoft = None;
}

fn begin_relogin(s: &mut State) {
    let Some(b) = s.mail.mailbox_mut() else {
        return;
    };
    let Some(address) = b.status.as_ref().and_then(|status| status.address.clone()) else {
        return;
    };
    let provider = if b.status.as_ref().is_some_and(|status| status.microsoft) {
        "outlook"
    } else {
        provider_of(&address, b.pop())
    };
    b.relogin = true;
    s.mail.login = LoginForm {
        provider: provider.into(),
        address: rune::TextEdit::new(&address),
        ..LoginForm::default()
    };
    // Y!mobile uses its own servers, not Yahoo! JAPAN's or overseas Yahoo's.
    if address
        .rsplit_once('@')
        .is_some_and(|(_, domain)| domain.eq_ignore_ascii_case("yahoo.ne.jp"))
    {
        s.mail.login.incoming = rune::TextEdit::new("ymobileimap.mail.yahoo.ne.jp:993");
        s.mail.login.outgoing = rune::TextEdit::new("ymobilesmtp.mail.yahoo.ne.jp:465");
    }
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

pub(crate) fn prepare_take_letter(
    s: &mut State,
    request: &serde_json::Value,
) -> Option<(String, DraftData)> {
    let island = request["path"]
        .as_str()
        .and_then(|path| path.trim_matches('/').split('/').next())
        .filter(|id| {
            s.islands
                .iter()
                .any(|i| i["id"] == *id && i["kind"] == "mail")
        })?
        .to_owned();
    let Some(account) = takeover_account(s, &island).map(str::to_owned) else {
        super::island_dock::open_mail(s, &island);
        s.mail.error = Some("邮箱还在读取，稍后再点修改。".into());
        return None;
    };
    if keep_written_draft(s, &island, "先发出或放弃正在写的草稿，再改 Bot 写的邮件。")
    {
        return None;
    }
    let body = &request["body"];
    let words = |key: &str| body[key].as_str().unwrap_or_default().to_owned();
    let id = |key: &str| body[key].as_str().map(str::to_owned);
    let people = |key: &str| match body[key].as_array() {
        Some(list) => list
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect::<Vec<_>>()
            .join(", "),
        None => words(key),
    };
    let draft = DraftData {
        to: people("to"),
        cc: people("cc"),
        subject: words("subject"),
        text: words("text"),
        reply_to: id("reply_to"),
        draft: id("draft"),
        in_reply_to: id("in_reply_to"),
        folder: request["query"]["folder"]
            .as_str()
            .unwrap_or("INBOX")
            .to_owned(),
        account: Some(account),
        ..Default::default()
    };
    Some((island, draft))
}

fn takeover_account<'a>(s: &'a State, island: &str) -> Option<&'a str> {
    s.mail
        .boxes
        .get(island)
        .filter(|b| !b.relogin && !b.needs_refresh)?
        .status
        .as_ref()?
        .address
        .as_deref()
}

fn keep_written_draft(s: &mut State, island: &str, message: &str) -> bool {
    if s.mail.drafts.get(island).is_some_and(|d| !d.untouched()) {
        super::island_dock::open_mail(s, island);
        s.mail.error = Some(message.into());
        s.mail.writing = true;
        open_card(s);
        true
    } else {
        false
    }
}

pub(crate) fn take_rejected_letter(s: &mut State, island: String, draft: DraftData) {
    if !takeover_account(s, &island)
        .is_some_and(|account| draft.account.as_deref() == Some(account))
        || !s
            .islands
            .iter()
            .any(|i| i["id"] == island && i["kind"] == "mail")
    {
        s.error = Some("邮箱账号已变化，请重新读取后操作。".into());
        return;
    }
    if keep_written_draft(s, &island, "Bot 的邮件请求已拒绝，你正在写的草稿已保留。")
    {
        return;
    }
    super::island_dock::open_mail(s, &island);
    s.mail.drafts.insert(island, Compose::new(draft));
    s.mail.writing = true;
    s.mail.confirmation = None;
    open_card(s);
}

const CARD_SIDE: f32 = 20.0;

fn composing(s: &View<'_>) -> bool {
    !s.docked && signed_in(s) && s.mail.writing && s.mail.compose().is_some()
}

pub(crate) fn card(state: &State, k: &Kit, width: f32) -> El {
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
        .children(foot(&view, k, width))
}

/// A drop opens the exact mailbox's draft. Sending and saving stay explicit actions.
pub(super) fn drop_into_draft(s: &mut State, id: &str, attach: impl FnOnce(&mut MailState)) {
    if !s.ready
        || s.mail.session.is_none()
        || s.mail.session != s.backend_session
        || s.mail.busy
        || s.mail.busy_for(id)
        || s.mail.confirming()
        || !super::island_dock::is_shown(s, id)
    {
        return;
    }
    let Some(address) = s
        .mail
        .boxes
        .get(id)
        .filter(|b| !b.relogin && !b.needs_refresh)
        .and_then(|b| b.status.as_ref())
        .and_then(|st| st.address.as_ref())
    else {
        return;
    };
    if s.mail
        .drafts
        .get(id)
        .is_some_and(|d| d.account.as_ref() != Some(address))
    {
        s.error = Some(tr("这份草稿属于另一个邮箱账号，请确认发件账号后再继续。"));
        return;
    }
    if s.mail.current.as_deref() != Some(id) {
        s.mail.cancel_assistant();
    }
    s.mail.activate(Some(id.to_owned()));
    s.mail.start_compose();
    attach(&mut s.mail);
    open_card(s);
}

pub(super) fn widget(state: &State, k: &Kit, id: &str, [width, height]: [f32; 2]) -> El {
    let fallback = MailUi::default();
    let mut view = View::new(state, Some(id.to_owned()), false, &fallback);
    view.docked = true;
    let header = head(&view, k, id);
    let island = id.to_owned();
    let mut tools = signed_in(&view).then(|| {
        super::island_dock::glance::toolbar(state, id, list_tools(&view, k, width).px(12.0).pt(4.0))
    });
    // Multi-select can grow to several rows. Keep the whole pane scrollable then,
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
        .child(panel_body(&view, k).px(12.0).pt(gap).pb(12.0));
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
    if ui.writing || ui.settings || ui.confirmation.is_some() || b.relogin {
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
    super::icon_key::icon_key(
        key,
        tr(label),
        glyph,
        if view.docked {
            super::island_dock::key_size(view, view.mail.current.as_deref().unwrap_or_default())
        } else {
            28.0
        },
        k,
        super::icon_key::Look::default().disabled(disabled),
        view.action(action),
    )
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

/// The provider's mark: the brand's own for the four it has, the mail glyph for the rest.
fn logo(provider: &str, k: &Kit) -> El {
    if matches!(provider, "gmail" | "icloud" | "qq" | "aliyun") {
        super::panels::connections::brand_mark_sized(provider, 16.0, k)
    } else {
        rune::icon(&super::panels::icons::MAIL, 16.0)
            .color(k.c.text_weak)
            .a11y_hidden()
    }
}

/// The provider an address's domain belongs to, for its mark and sign-in form.
fn provider_of(address: &str, pop: bool) -> &'static str {
    let domain = address.rsplit_once('@').map_or("", |(_, domain)| domain);
    match domain.to_ascii_lowercase().as_str() {
        "gmail.com" | "googlemail.com" => "gmail",
        "icloud.com" | "me.com" | "mac.com" => "icloud",
        "qq.com" | "vip.qq.com" | "foxmail.com" => "qq",
        "163.com" => "163",
        "126.com" => "126",
        "yahoo.co.jp" | "ymail.ne.jp" => "yahoojp",
        "yahoo.ne.jp" => "imap",
        "aliyun.com" => "aliyun",
        domain if domain.starts_with("yahoo.") => "yahoo",
        _ if pop => "pop",
        _ => "imap",
    }
}

/// Non-interactive list row layout (no misleading hover fill on static headers or status rows).
fn list_line_static(min_h: f32, leading: Option<El>, title: El, subtitle: Option<El>) -> El {
    let mut words = col().grow(1.0).min_w(0.0).gap(2.0).child(title);
    if let Some(subtitle) = subtitle {
        words = words.child(subtitle);
    }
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

/// ListRow sm/md: leading, a title over a subtitle, trailing; no side inset inside a divided list.
fn list_line(k: &Kit, min_h: f32, leading: Option<El>, title: El, subtitle: Option<El>) -> El {
    list_line_static(min_h, leading, title, subtitle).hover(crate::theme::hover_fill(k))
}

fn row_title(words: impl Into<String>, k: &Kit, strong: bool) -> El {
    text(words.into())
        .font(crate::theme::font(
            k,
            13.0,
            if strong { 650.0 } else { 500.0 },
        ))
        .color(k.c.text_base)
        .max_lines(1)
}

fn row_subtitle(words: impl Into<String>, k: &Kit, strong: bool) -> El {
    text(words.into())
        .font(crate::theme::font(
            k,
            12.0,
            if strong { 650.0 } else { 400.0 },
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

/// The attachment's format at a glance, as Mail and Gmail show it: a page with its type on a
/// coloured tag (PDF red, Word blue, sheets green…), a plain page when the type is unknown.
fn file_mark(name: &str, k: &Kit) -> El {
    let extension = name
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .filter(|extension| (1..=4).contains(&extension.len()))
        .unwrap_or_default();
    let hue = match extension.as_str() {
        "pdf" => Some("#e5484d"),
        "doc" | "docx" | "rtf" | "pages" => Some("#2f6feb"),
        "xls" | "xlsx" | "csv" | "tsv" | "numbers" => Some("#1f9d55"),
        "ppt" | "pptx" | "key" => Some("#e8730c"),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic" | "svg" => Some("#8e4ec6"),
        "mp3" | "wav" | "m4a" | "ogg" | "flac" => Some("#d6409f"),
        "mp4" | "webm" | "mov" => Some("#0e9aa7"),
        "zip" | "rar" | "7z" | "gz" | "tar" => Some("#a16d2b"),
        _ => None,
    }
    .and_then(crate::theme::parse);
    let mark = el().size(26.0, 30.0).a11y_hidden().child(
        rune::icon(&super::icons::FILE, FILE_MARK)
            .color(hue.map_or(k.c.text_weak, |hue| hue.alpha(0.7)))
            .pin(Some(-2.0), Some(0.0), None, None),
    );
    let Some(hue) = hue else {
        return mark;
    };
    mark.child(
        row()
            .pin(Some(-1.0), None, None, Some(4.0))
            .px(2.0)
            .h(11.0)
            .radius(crate::theme::radius::XS)
            .center_y()
            .fill(hue)
            .child(
                text(extension.to_ascii_uppercase())
                    .font(crate::theme::font(k, EXTENSION_MARK, 700.0))
                    .color(rune::Color::WHITE),
            ),
    )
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
            .disabled(blocked)
            .item("mail-assistant", tr("邮件助手"), pick(assistant))
            .disabled(blocked)
            .group(controls)
    } else {
        controls
    }
}

fn head(s: &View<'_>, k: &Kit, id: &str) -> El {
    let blocked = s.mail.busy || !s.ready || s.mail.session.is_none();
    let name = island_name(s, id);
    let name = name.as_str();
    if !s.docked {
        let bar = super::reader::bar("mail-widget-header").px(CARD_SIDE);
        let bar = if composing(s) {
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
                        .shrink_by(4.0)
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
        let bar = bar.child(tool(
            s,
            "mail-card-close",
            "关闭面板",
            &super::icons::X,
            s.mail.busy,
            k,
            close_card,
        ));
        return super::reader::head(k, bar);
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
        return body.child(note(tr("选择一个邮箱，或添加邮箱。"), k));
    };
    let Some(status) = b.status.as_ref() else {
        if s.mail.error.is_some() {
            return body.child(btn(s, "mail-refresh", "刷新", s.mail.busy, k, |s| {
                s.mail.refresh()
            }));
        }
        return body.child(super::loading(k).key("mail-loading"));
    };
    if status.address.is_none() || b.relogin {
        body = body.child(group(k).child(sign_in(s, k)));
        if b.relogin && s.mail.microsoft.is_none() {
            body = body.child(row().child(text_link(
                s,
                "mail-relogin-cancel",
                tr("取消"),
                s.mail.busy,
                k,
                |s, _| cancel_relogin(s),
            )));
        }
        return body;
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
        body.child(row().w_full().child(btn(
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
fn foot(s: &View<'_>, k: &Kit, width: f32) -> Option<El> {
    let b = s.mail.mailbox()?;
    if !signed_in(s) {
        return None;
    }
    let tools = if composing(s) {
        return Some(compose_tools(s, k).px(CARD_SIDE).pt(8.0).pb(14.0));
    } else if b.letter.is_some() {
        letter_tools(s, k, width - 2.0 * CARD_SIDE)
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

/// A sign-in at Microsoft is out in the browser: whose it is, and the two things left to do here.
fn microsoft_wait(s: &View<'_>, wait: &MicrosoftWait, k: &Kit) -> El {
    let waiting = tr("等待授权");
    col()
        .w_full()
        .gap(8.0)
        .key("mail-microsoft-wait")
        .child(
            list_line_static(
                44.0,
                Some(logo("outlook", k)),
                row_title(wait.address.clone(), k, false),
                Some(row_subtitle(waiting.clone(), k, false)),
            )
            .role("status")
            .label(waiting)
            .child(super::parts::spinner(k, 14.0)),
        )
        .child(note(tr("请在浏览器完成授权，然后返回这里。"), k))
        .child(
            row()
                .gap(6.0)
                .flex_wrap()
                .child(btn(
                    s,
                    "mail-microsoft-open",
                    "重新打开浏览器",
                    false,
                    k,
                    |s| {
                        if let Some(wait) = &s.mail.microsoft {
                            s.mail.error = crate::desktop::open_private_url(&wait.url).err();
                        }
                    },
                ))
                // The server is not told: a sign-in nobody finishes expires there by itself.
                .child(super::panels::beside_chat(
                    s,
                    k,
                    ButtonVariant::Ghost,
                    "mail-microsoft-cancel",
                    "取消",
                    false,
                    s.action(|s| {
                        s.mail.microsoft = None;
                    }),
                )),
        )
}

fn sign_in(s: &View<'_>, k: &Kit) -> El {
    if let Some(wait) = &s.mail.microsoft {
        return microsoft_wait(s, wait, k);
    }
    let f = &s.mail.login;
    let blocked = s.mail.busy || !s.ready || s.mail.session.is_none();
    if f.provider.is_empty() {
        let rows = PROVIDERS
            .iter()
            // Microsoft sends the owner back to this app's own listener, which a phone lacks.
            .filter(|p| !(super::quota::PHONE && p.id == "outlook"))
            .map(|p| {
                let id = p.id;
                let base = if blocked {
                    list_line_static(
                        32.0,
                        Some(logo(id, k)),
                        row_title(tr(p.name), k, false),
                        None,
                    )
                } else {
                    list_line(
                        k,
                        32.0,
                        Some(logo(id, k)),
                        row_title(tr(p.name), k, false),
                        None,
                    )
                };
                let line = base
                    .child(
                        rune::icon(&super::icons::CHEVRON_RIGHT, 14.0)
                            .color(k.c.text_muted)
                            .a11y_hidden(),
                    )
                    .key(format!("mail-provider-{id}"))
                    .role("button")
                    .label(tr(p.name))
                    .focusable(!blocked)
                    .disabled(blocked);
                if blocked {
                    line.opacity(0.45)
                } else {
                    line.focus_halo(k, crate::theme::radius::MD)
                        .on_press(s.action(move |s: &mut State| {
                            s.mail.login.provider = id.into();
                            s.mail.login.clear_secret();
                        }))
                }
            })
            .collect();
        return super::divided(k, rows).key("mail-providers");
    }
    let Some(p) = provider(&f.provider) else {
        return el();
    };
    let mut rows = vec![
        list_line_static(
            32.0,
            Some(logo(p.id, k)),
            row_title(tr(p.name), k, false),
            None,
        )
        .child(text_link(
            s,
            "mail-provider-change",
            tr("更换"),
            blocked,
            k,
            |s, _| {
                s.mail.login.provider.clear();
                s.mail.login.clear_secret();
            },
        )),
    ];
    if p.id == "gmail"
        && s.mail
            .mailbox()
            .and_then(|b| b.status.as_ref())
            .is_some_and(|st| st.google)
    {
        rows.push(row().w_full().child(primary(
            s,
            "mail-google",
            "用已连接的 Google 账号",
            None,
            blocked,
            k,
            |s| invoke(s, MailAction::Google),
        )));
        return super::divided(k, rows).gap(3.5);
    }
    let input = |edit: &rune::TextEdit,
                 label: String,
                 placeholder: Option<String>,
                 secure: bool,
                 key: &str,
                 pick: fn(&mut State) -> &mut rune::TextEdit| {
        let mut field = TextInput::new(edit)
            .label(label)
            .width(None)
            .disabled(blocked)
            .on_edit(s.edit(pick))
            .plain();
        if secure {
            field = field.secure();
        }
        if let Some(placeholder) = placeholder {
            field = field.placeholder(placeholder);
        }
        crate::theme::well(k, field.build(k), edit.focused).key(key.to_owned())
    };
    rows.push(super::field::field(
        k,
        tr("邮箱地址"),
        false,
        input(
            &f.address,
            tr("邮箱地址"),
            (p.id == "gmail").then(|| tr("例如 me@gmail.com…")),
            false,
            "mail-login-address",
            |s| &mut s.mail.login.address,
        ),
    ));
    if p.id == "outlook" {
        rows.push(row().w_full().child(primary(
            s,
            "mail-microsoft",
            "用 Microsoft 账号登录",
            None,
            blocked || super::quota::PHONE || !f.address.text.contains('@'),
            k,
            |s| {
                let address = s.mail.login.address.text.trim().to_owned();
                invoke(s, |scope| MailAction::Microsoft { scope, address });
            },
        )));
        return super::divided(k, rows).gap(3.5);
    }
    let mut secret = col().w_full().gap(4.0).child(super::field::field(
        k,
        tr(p.secret),
        false,
        input(
            &f.password,
            tr(p.secret),
            None,
            true,
            "mail-login-password",
            |s| &mut s.mail.login.password,
        ),
    ));
    if !p.help.is_empty() {
        let help = p.help.to_owned();
        secret = secret.child(row().child(text_link(
            s,
            "mail-password-help",
            tr(p.help_label),
            false,
            k,
            move |s, _| s.dispatch(Action::OpenUrl(help.clone())),
        )));
    }
    rows.push(secret);
    let custom = p.incoming.is_empty();
    if custom {
        rows.push(super::field::field(
            k,
            tr("收信服务器"),
            false,
            input(
                &f.incoming,
                tr("收信服务器"),
                Some(if p.id == "pop" {
                    tr("例如 pop.example.com:995…")
                } else {
                    tr("例如 imap.example.com:993…")
                }),
                false,
                "mail-login-incoming",
                |s| &mut s.mail.login.incoming,
            ),
        ));
        rows.push(super::field::field(
            k,
            tr("发信服务器"),
            false,
            input(
                &f.outgoing,
                tr("发信服务器"),
                Some(tr("例如 smtp.example.com:465…")),
                false,
                "mail-login-outgoing",
                |s| &mut s.mail.login.outgoing,
            ),
        ));
        // Some servers sign in with a name other than the address.
        rows.push(super::field::field(
            k,
            tr("用户名"),
            false,
            input(
                &f.user,
                tr("用户名"),
                Some(tr("留空使用邮箱地址")),
                false,
                "mail-login-user",
                |s| &mut s.mail.login.user,
            ),
        ));
    }
    let invalid = blocked
        || !f.address.text.contains('@')
        || f.password.text.is_empty()
        || (custom && (f.incoming.text.trim().is_empty() || f.outgoing.text.trim().is_empty()));
    rows.push(
        row().w_full().child(
            primary(
                s,
                "mail-login-submit",
                "登录邮箱",
                None,
                invalid,
                k,
                |s| {
                    let attempt = s.mail.login.take_attempt();
                    match (attempt, s.mail.scope()) {
                        (Ok(attempt), Some(scope)) => {
                            s.mail.enqueue(MailAction::Login { scope, attempt })
                        }
                        (Err(error), _) => s.mail.error = Some(error),
                        _ => {
                            s.mail.login.clear_secret();
                            s.mail.error = Some(tr("后台未连接。"));
                        }
                    }
                },
            )
            .default_button(),
        ),
    );
    super::divided(k, rows).gap(3.5)
}

fn address_label_width(k: &Kit, labels: [&str; 3]) -> f32 {
    let face = crate::theme::font(k, 12.0, 500.0);
    labels
        .into_iter()
        .map(|label| rune::text::measure(&tr(label), &[], face, None).0)
        .fold(0.0, f32::max)
        .ceil()
}

fn compose(s: &View<'_>, k: &Kit, body: El) -> El {
    let d = s.mail.compose().unwrap();
    let id = s.mail.current.clone().unwrap();
    let blocked = s.mail.busy || !s.ready || s.mail.session.is_none();
    // The mailbox reads itself again now and then: the letter takes every word meanwhile.
    let leaving = s.mail.draft_leaving;
    let mut body = body.gap(10.0).key(format!("mail-compose-{id}"));
    let account = s
        .mail
        .mailbox()
        .and_then(|b| b.status.as_ref())
        .and_then(|st| st.address.as_deref())
        .unwrap_or("");
    if d.account.as_deref() != Some(account) {
        let account = account.to_string();
        body = body.child(
            group(k)
                .child(copy(
                    tr("这份草稿属于另一个邮箱账号。确认后才会使用当前账号发送。"),
                    k,
                ))
                .child(btn(
                    s,
                    "mail-adopt-draft-account",
                    "使用当前发件账号继续",
                    blocked,
                    k,
                    move |s| {
                        if let Some(d) = s.mail.compose_mut() {
                            d.account = Some(account.clone());
                            d.changed();
                        }
                    },
                )),
        );
    }
    let mut recipients = row().w_full().center_y().gap(8.0).child(
        draft_input(s, k, &id, "to", "收件人", leaving)
            .grow(1.0)
            .min_w(0.0),
    );
    if !d.show_cc {
        let cc = format!("mail-draft-cc-{id}");
        recipients = recipients.child(
            text_link(s, "mail-show-cc", tr("抄送"), leaving, k, move |s, tx| {
                if let Some(d) = s.mail.compose_mut() {
                    d.show_cc = true;
                    tx.focus_when_shown_in(cc.clone(), "input", false);
                }
            })
            .label(tr("添加抄送"))
            .help(tr("添加抄送")),
        );
    }
    // Include Cc while hidden so expanding it never shifts the input column.
    let label_width = address_label_width(k, ["收件人", "抄送", "邮件主题"]);
    let field =
        |label: &str, input| super::reader::fact_with_width(k, label, input, label_width).py(3.0);
    let mut rows = vec![field("收件人", recipients)];
    if d.show_cc {
        let mut cc = row().w_full().center_y().gap(8.0).child(
            draft_input(s, k, &id, "cc", "抄送", leaving)
                .grow(1.0)
                .min_w(0.0),
        );
        if d.cc.text.is_empty() && d.cc.preedit().is_none() {
            cc = cc.child(tool(
                s,
                "mail-hide-cc",
                "收起",
                &super::icons::X,
                leaving,
                k,
                |s| {
                    if let Some(d) = s.mail.compose_mut()
                        && d.cc.text.is_empty()
                    {
                        d.show_cc = false;
                    }
                },
            ));
        }
        rows.push(field("抄送", cc));
    }
    rows.push(field(
        "邮件主题",
        draft_input(s, k, &id, "subject", "邮件主题", leaving),
    ));
    body = body.child(super::grouped(k, rows).key("mail-draft-envelope"));
    let edit_id = id.clone();
    let change_id = id.clone();
    let rich_text = s.mail.mailbox().is_some_and(Mailbox::supports_rich_text);
    let keep_formatting = !rich_text && d.formatted();
    let attachable = s.mail.mailbox().is_some_and(Mailbox::supports_attachments);
    let clip = super::icon_key::icon_key(
        "mail-attach",
        tr("添加附件"),
        &super::icons::PAPERCLIP,
        28.0,
        k,
        super::icon_key::Look::default().disabled(blocked || !attachable),
        |_| {},
    );
    let clip = if blocked || !attachable {
        if !attachable {
            clip.help(tr("当前邮箱账号暂不支持添加附件"))
        } else {
            clip
        }
    } else {
        clip.on_press(s.tx(pick_files))
    };
    let tools = if rich_text {
        format_bar(s, k, &d.text, leaving)
    } else {
        row().center_y()
    };
    const FILE_ROW: f32 = 36.0;
    // Keep the toolbar, one line of text and one attachment reachable when notices
    // push the form into its outer scroll view.
    let file_space = if d.files.is_empty() {
        0.0
    } else {
        FILE_ROW + 1.0
    };
    const TOOLBAR_PADDING: f32 = 4.0;
    const BODY_MARGIN: f32 = 7.0;
    const BOTTOM: f32 = 6.0;
    let toolbar = 28.0 + TOOLBAR_PADDING * 2.0 + 1.0;
    let writing = crate::theme::line(k, 13.0) * 1.6 + BODY_MARGIN * 2.0;
    let mut editor = crate::theme::card(k)
        .key("mail-editor")
        .grow(1.0)
        .min_h(toolbar + writing + file_space + BOTTOM)
        .px(10.0)
        .pb(BOTTOM)
        .child(
            tools
                .w_full()
                .py(TOOLBAR_PADDING)
                .child(el().grow(1.0))
                .child(clip.shrink()),
        )
        .child(crate::theme::hairline(k));
    if keep_formatting {
        body = body.child(
            group(k)
                .child(note(tr(RICH_DRAFT_REQUIRES_UPDATE), k))
                .role("status")
                .key("mail-draft-format-unavailable"),
        );
    }
    let mut document = crate::view::parts::Textarea::new(&d.text)
        .label(tr("正文"))
        .placeholder(tr("正文"))
        .disabled(leaving || keep_formatting)
        .on_edit(s.edit(move |s: &mut State| {
            if let Some(d) = s.mail.drafts.get_mut(&edit_id) {
                &mut d.text
            } else {
                &mut s.mail.uis.entry(edit_id.clone()).or_default().scratch
            }
        }))
        .on_change(s.tx(move |s: &mut State, _| {
            if let Some(d) = s.mail.drafts.get_mut(&change_id) {
                d.changed();
            }
        }))
        .document(k)
        .my(BODY_MARGIN)
        .key(format!("mail-draft-text-{id}"));
    if let Some(signature) = s
        .mail
        .mailbox()
        .and_then(|b| b.status.as_ref())
        .map(|st| &st.signature)
        .filter(|st| !st.is_empty())
    {
        document = document
            .child(note(format!("-- \n{signature}"), k).font(crate::theme::font(k, 12.0, 400.0)));
    }
    editor = editor.child(super::parts::scrollbar(k, document));
    if d.text.focused && !leaving && !keep_formatting {
        let line = crate::theme::accent_line(k, k.c.bg_accent.alpha(0.55));
        editor = editor.outline(1.0, 0.0, line);
    }
    if !d.files.is_empty() {
        let rows = d
            .files
            .iter()
            .enumerate()
            .map(|(index, file)| {
                row()
                    .w_full()
                    .center_y()
                    .gap(8.0)
                    .min_h(FILE_ROW)
                    .child(file_mark(&file.name, k))
                    .child(
                        row_title(file.name.clone(), k, true)
                            .min_w(0.0)
                            .shrink()
                            .help(file.name.clone()),
                    )
                    .child(small(size_label(file.size), k))
                    .child(el().grow(1.0))
                    .child(tool(
                        s,
                        format!("mail-unattach-{index}"),
                        "移除附件",
                        &super::icons::X,
                        blocked,
                        k,
                        move |s| {
                            if let Some(d) = s.mail.compose_mut()
                                && index < d.files.len()
                            {
                                d.files.remove(index);
                                d.changed();
                            }
                        },
                    ))
            })
            .collect();
        editor = editor
            .child(crate::theme::hairline(k))
            .child(super::parts::bare_dialog_scroll(
                k,
                super::divided(k, rows)
                    .key("mail-draft-files")
                    .shrink()
                    .min_h(FILE_ROW)
                    .max_h(FILE_ROW * 2.0 + 1.0)
                    .scroll(rune::ScrollSpec {
                        stick_bottom: false,
                    }),
            ));
    }
    body = body.child(editor);
    if d.uncertain {
        body = body.child(
            group(k)
                .child(copy(
                    tr("上次发送或保存结果不确定。请先检查已发送和草稿箱，避免重复邮件。"),
                    k,
                ))
                .child(
                    Checkbox::new(d.checked_sent)
                        .label(tr("我已检查邮箱，仍需要手动重试"))
                        .on_toggle(s.action(|s: &mut State| {
                            if let Some(d) = s.mail.compose_mut() {
                                d.checked_sent = !d.checked_sent;
                            }
                        }))
                        .build(k)
                        .key("mail-uncertain-checked"),
                ),
        );
    }
    body
}

/// The paperclip: the system's file picker, or Rune's own in fixtures.
fn pick_files(s: &mut State, tx: &mut rune::Tx) {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        let _ = tx;
        let owner = s.mail.current.clone();
        return super::composer_attachments::choose(s, move |s, files| {
            s.mail.activate(owner.clone());
            s.mail.attach(files);
        });
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    if !s.fixture {
        if s.file_picker.is_some() {
            return;
        }
        // rfd starts its sheet when the future is made: make it here, on the UI thread.
        let future = super::file_dialog(s, tx, |picker| {
            picker.set_title(tr("添加附件")).pick_files()
        });
        let owner = s.mail.current.clone();
        super::composer_attachments::native_picker(
            s,
            tx,
            async move {
                future
                    .await
                    .map(|files| files.iter().map(|f| f.path().to_path_buf()).collect())
            },
            move |s, files| {
                s.mail.activate(owner.clone());
                s.mail.attach(files);
            },
        );
        return;
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let owner = s.mail.current.clone();
        tx.open_file(
            rune::FileDialogOptions {
                title: tr("添加附件"),
                ..Default::default()
            },
            move |s: &mut State, result, _| match result {
                Ok(Some(path)) => {
                    s.mail.activate(owner.clone());
                    s.mail.attach(vec![path]);
                }
                Ok(None) => {}
                Err(_) => s.mail.error = Some("无法打开文件选择器，请重试。".into()),
            },
        );
    }
}

/// The draft's formatting: bold, italic, underline, strikethrough, then the three kinds of
/// paragraph. A key stands raised while the caret's text has it.
fn format_bar(s: &View<'_>, k: &Kit, text: &rune::TextEdit, blocked: bool) -> El {
    use rune::{Block, Mark};
    let block = text.current_block();
    let marks: [(&'static str, &str, &'static rune::Icon, Mark); 4] = [
        ("bold", "粗体", &super::icons::BOLD_TEXT, Mark::Bold),
        ("italic", "斜体", &super::icons::ITALIC_TEXT, Mark::Italic),
        (
            "underline",
            "下划线",
            &super::icons::UNDERLINE_TEXT,
            Mark::Underline,
        ),
        ("strike", "删除线", &super::icons::STRIKE_TEXT, Mark::Strike),
    ];
    let blocks: [(&'static str, &str, &'static rune::Icon, Block); 3] = [
        (
            "bullets",
            "项目符号",
            &super::icons::BULLET_LIST,
            Block::Bullet(0),
        ),
        (
            "numbers",
            "编号",
            &super::icons::NUMBER_LIST,
            Block::Numbered(0),
        ),
        ("quote", "引用", &super::icons::QUOTE_TEXT, Block::Quote),
    ];
    let key =
        |name: &str, label: &str, glyph, on: bool, action: Box<dyn Fn(&mut rune::TextEdit)>| {
            let button = super::icon_key::icon_key(
                format!("mail-format-{name}"),
                tr(label),
                glyph,
                28.0,
                k,
                if on {
                    super::icon_key::Look::secondary()
                } else {
                    super::icon_key::Look::default()
                }
                .disabled(blocked),
                s.action(move |s: &mut State| {
                    if let Some(d) = s.mail.compose_mut() {
                        action(&mut d.text);
                        d.changed();
                    }
                }),
            )
            .shrink();
            if on {
                button
            } else {
                button.fill(rune::Color::TRANSPARENT)
            }
        };
    let mut bar = row().key("mail-format").gap(1.0).center_y();
    for (name, label, glyph, mark) in marks {
        let on = text.has_mark(&mark);
        bar = bar.child(key(
            name,
            label,
            glyph,
            on,
            Box::new(move |t| t.toggle_mark(mark.clone())),
        ));
    }
    bar = bar.child(
        el().w(1.0)
            .h(15.0)
            .mx(4.0)
            .fill(crate::theme::separator(k))
            .a11y_hidden(),
    );
    for (name, label, glyph, kind) in blocks {
        let on = std::mem::discriminant(&block) == std::mem::discriminant(&kind);
        bar = bar.child(key(
            name,
            label,
            glyph,
            on,
            Box::new(move |t| t.toggle_block(kind)),
        ));
    }
    bar
}

/// A key of a foot: its key, what it is called aloud and the shorter words it opens out to,
/// its glyph, whether it is off, what it does.
struct FootTool {
    key: &'static str,
    labels: [&'static str; 2],
    glyph: &'static rune::Icon,
    disabled: bool,
    help: Option<String>,
    action: Box<dyn Fn(&mut State)>,
}

/// A foot's keys in a row. The one under the pointer opens out into a primary with its words
/// and the rest close to glyphs; with none under it, `rest` is the open one.
fn foot_row(
    s: &View<'_>,
    k: &Kit,
    width: f32,
    rest: Option<&'static str>,
    tools: Vec<FootTool>,
) -> El {
    let open = s
        .mail
        .foot_hover
        .filter(|key| tools.iter().any(|t| t.key == *key && !t.disabled))
        .or(rest);
    // Reserve the other icons before expanding the active label in this language.
    let gap = if tools.len() > 3 { 4.0 } else { 8.0 };
    let count = tools.len() as f32;
    let icon_width = ((width + gap) / count - gap).min(32.0);
    let available = (width - (count - 1.0) * (icon_width + gap)).min(190.0);
    // Clear `foot_hover` only when the pointer leaves the row so crossing the gap between
    // adjacent keys never snaps the default key back open and oscillates under the pointer.
    let mut row = row()
        .key("mail-letter-footer")
        .w_full()
        .gap(gap)
        .center_y()
        .justify_end()
        .on_hover_change(s.hover(|s: &mut State, inside| {
            if !inside {
                s.mail.foot_hover = None;
            }
        }));
    for FootTool {
        key,
        labels: [aloud, words],
        glyph,
        disabled,
        help,
        action,
    } in tools
    {
        let active = open == Some(key);
        // One button open or closed: the glyph slides and the words fade inside it, rather
        // than a glyph key and a primary cross-fading their two glyphs over each other.
        let motion = rune::Spring::from_motion(0.42, 0.0);
        let words = tr(words);
        let open = active && {
            let font = crate::theme::font(k, 13.0, 600.0);
            let label = rune::text::measure(&words, &[], font, None).0;
            label + 16.0 + 6.0 + 2.0 * 12.0 <= available
        };
        let button = crate::theme::Button::new(tr(aloud))
            .variant(if active {
                ButtonVariant::Submit
            } else {
                ButtonVariant::Ghost
            })
            .disabled(disabled)
            .on_press(s.action(action))
            .label_with(move |style, color| {
                // Closed, the words fold to nothing beside the glyph and fade, so the glyph
                // stays centred and no word trails a closing key.
                let words = text(words)
                    .font(style)
                    .color(color)
                    .max_lines(1)
                    .key(format!("{key}-words"))
                    .motion(motion)
                    .opacity(if open { 1.0 } else { 0.0 })
                    .opacity_motion(if open {
                        rune::Spring::from_motion(0.3, 0.0)
                    } else {
                        rune::Spring::NONE
                    });
                let words = if open { words.pl(6.0) } else { words.w(0.0) };
                rune::row()
                    .key(format!("{key}-label"))
                    .center_y()
                    .child(
                        rune::icon(glyph, 16.0)
                            .color(color)
                            .key(format!("{key}-glyph"))
                            .motion(motion)
                            .a11y_hidden(),
                    )
                    .child(words.a11y_hidden())
            })
            .build_beside_chat(s, k)
            .key(key)
            .motion(motion)
            .clip_rounded(crate::theme::radius::PILL);
        let button = if open {
            button.grow(1.0).max_w(190.0)
        } else {
            button.px(0.0).w(icon_width)
        };
        let button = if let Some(tip) = help {
            button.help(tip)
        } else if active && !open {
            button.help(tr(aloud))
        } else {
            button
        };
        let button = if disabled {
            button
        } else {
            button.on_hover_change(s.hover(move |s: &mut State, inside| {
                if inside {
                    s.mail.foot_hover = Some(key);
                }
            }))
        };
        row = row.child(button);
    }
    row
}

fn compose_tools(s: &View<'_>, k: &Kit) -> El {
    let d = s.mail.compose().unwrap();
    let blocked = s.mail.busy || !s.ready || s.mail.session.is_none();
    let unsure = d.uncertain && !d.checked_sent;
    let keep_formatting =
        d.formatted() && !s.mail.mailbox().is_some_and(Mailbox::supports_rich_text);
    let mut tools = row()
        .key("mail-compose-footer")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(tool(
            s,
            "mail-compose-discard",
            "放弃草稿",
            &super::icons::TRASH_2,
            blocked,
            k,
            |s| {
                if let Some(id) = s.mail.current.clone() {
                    s.mail.confirmation = Some(Confirmation::DiscardDraft(id));
                }
            },
        ));
    if s.mail
        .mailbox()
        .is_some_and(|b| !b.pop() && b.named("drafts").is_some())
    {
        tools = tools.child(tool(
            s,
            "mail-compose-save",
            "存草稿",
            &super::panels::icons::FILE_TEXT,
            blocked || unsure || keep_formatting,
            k,
            |s| {
                let result = s.mail.submit(true);
                action_result(s, result);
            },
        ));
    }
    tools.child(el().grow(1.0)).child(
        primary(
            s,
            "mail-compose-send",
            "发送",
            Some(&super::icons::SEND),
            blocked || d.to.text.trim().is_empty() || unsure || keep_formatting,
            k,
            |s| {
                let result = s.mail.submit(false);
                action_result(s, result);
            },
        )
        .max_w(124.0),
    )
}

fn draft_input(
    s: &View<'_>,
    k: &Kit,
    id: &str,
    field: &'static str,
    label: &str,
    blocked: bool,
) -> El {
    let d = s.mail.drafts.get(id).unwrap();
    let edit = match field {
        "to" => &d.to,
        "cc" => &d.cc,
        _ => &d.subject,
    };
    let edit_id = id.to_string();
    let change_id = id.to_string();
    let input = TextInput::new(edit)
        .label(tr(label))
        .width(None)
        .disabled(blocked)
        .on_edit(s.edit(move |s: &mut State| {
            if let Some(d) = s.mail.drafts.get_mut(&edit_id) {
                match field {
                    "to" => &mut d.to,
                    "cc" => &mut d.cc,
                    _ => &mut d.subject,
                }
            } else {
                &mut s.mail.uis.entry(edit_id.clone()).or_default().scratch
            }
        }))
        .on_change(s.tx(move |s: &mut State, _| {
            if let Some(d) = s.mail.drafts.get_mut(&change_id) {
                d.changed();
            }
        }))
        .plain()
        .build(k);
    let input = if field == "subject" {
        input
    } else {
        input.help(tr("多个地址用逗号隔开…"))
    };
    if edit.focused && !blocked {
        crate::theme::well(k, input, true)
    } else {
        input
    }
    .key(format!("mail-draft-{field}-{id}"))
}

fn folder_icon(role: Option<&str>) -> &'static rune::Icon {
    match role {
        Some("sent") => &super::icons::SEND,
        Some("drafts") => &super::panels::icons::FILE_TEXT,
        Some("junk") => &super::icons::TRIANGLE_ALERT,
        Some("archive") => &super::icons::ARCHIVE,
        Some("trash") => &super::icons::TRASH_2,
        Some("inbox") => &super::icons::INBOX,
        _ => &super::panels::icons::FOLDER,
    }
}

/// The everyday folders that can stand as tabs; drafts and junk always wait in the menu.
const TAB_ROLES: [&str; 4] = ["inbox", "sent", "trash", "archive"];

/// The folders that stand as tabs: the everyday four the owner kept, then the ones pinned.
fn tab_folders(b: &Mailbox) -> Vec<&Folder> {
    let pins = b.status.as_ref().map_or(&[][..], |status| &status.pins);
    let everyday = TAB_ROLES
        .iter()
        .filter(|role| b.setting_roles.iter().any(|kept| kept == *role))
        .filter_map(|role| b.folders.iter().find(|f| f.role.as_deref() == Some(*role)));
    let pinned = pins
        .iter()
        .filter_map(|name| b.folders.iter().find(|f| &f.name == name));
    let mut tabs: Vec<&Folder> = Vec::new();
    for folder in everyday.chain(pinned) {
        if !tabs.iter().any(|tab| tab.name == folder.name) {
            tabs.push(folder);
        }
    }
    tabs
}

fn other_folders<'a>(b: &'a Mailbox, tabs: &[&Folder]) -> Vec<&'a Folder> {
    b.folders
        .iter()
        .filter(|f| !tabs.iter().any(|tab| tab.name == f.name))
        .collect()
}

/// What a folder is called: its role's name, or its own without the server's prefix.
fn folder_title(folder: &Folder) -> String {
    match folder.role.as_deref() {
        Some(role) => tr(role_name(role)),
        None => ["INBOX.", "INBOX/", "[Gmail]/"]
            .iter()
            .find_map(|prefix| folder.label.strip_prefix(prefix))
            .unwrap_or(&folder.label)
            .to_owned(),
    }
}

fn pin(s: &mut State, name: &str, on: bool) {
    let Some(mut pins) = s
        .mail
        .mailbox()
        .and_then(|b| b.status.as_ref())
        .map(|status| status.pins.clone())
    else {
        return;
    };
    pins.retain(|pinned| pinned != name);
    if on {
        pins.push(name.to_owned());
    }
    invoke(s, |scope| MailAction::Settings {
        scope,
        settings: json!({"pins": pins}),
    });
}

pub(super) const FOLDERS_MENU: &str = "mail-folders";
/// The file type lettered on an attachment's icon: part of the drawing, not a line of text.
const EXTENSION_MARK: f32 = 7.5;
/// An attachment's page, drawn large enough to carry that lettering.
const FILE_MARK: f32 = 30.0;

pub(super) fn folders_anchor(s: &State) -> Option<String> {
    let id = s.mail.current.as_deref()?;
    Some(format!("mail-folders-more-{id}"))
}

/// Other folders: every folder that is not a tab. A press opens one; carried up into the row of
/// tabs, it stays there as a tab of its own.
pub(super) fn folders_menu(s: &State, k: &Kit) -> Option<super::menu::Menu> {
    let b = s.mail.mailbox()?;
    let tabs = tab_folders(b);
    let ready = s.ready && s.mail.session.is_some() && !s.mail.busy;
    let face = crate::theme::font(k, 13.0, 500.0);
    let mut list = super::menu::Menu::new(260.0);
    for folder in other_folders(b, &tabs) {
        let title = folder_title(folder);
        let chosen = folder.name == b.folder;
        let (width, _) = rune::text::measure(&title, &[], face, None);
        let rect_key = format!("folder\0{}", folder.name);
        let (store_key, open, carried, kept) = (
            rect_key.clone(),
            folder.name.clone(),
            title.clone(),
            folder.name.clone(),
        );
        let line = super::menu::line(
            k,
            format!("mail-other-{}", folder.name),
            title,
            Some(rune::icon(folder_icon(folder.role.as_deref()), 16.0).color(k.c.text_base)),
            None,
            false,
            Some(chosen),
            false,
        )
        .on_drawn_layout_tx(move |s: &mut State, rect, tx: &mut rune::Tx| {
            s.mail.row_rects.insert(store_key.clone(), rect);
            tx.live_only();
        });
        let line = if ready {
            line.on_press(move |s: &mut State| {
                super::panels::close(s);
                s.mail.folder(open.clone());
            })
            .on_drag(
                move |s: &mut State, drag: &mut rune::Drag, tx: &mut rune::Tx| {
                    let zoom = crate::theme::zoom(s);
                    match drag.phase {
                        Phase::Down => drag.data = 0.0,
                        Phase::Move if drag.dx.hypot(drag.dy) > 6.0 => {
                            drag.data = 1.0;
                            // A folder chip follows the pointer, and the row of tabs lights up for it.
                            s.carry_window = Some(tx.window_key().unwrap_or("main").to_owned());
                            s.mail.folder_drag = s.mail.row_rects.get(&rect_key).map(|rect| {
                                (
                                    [rect[0] / zoom + drag.x, rect[1] / zoom + drag.y],
                                    carried.clone(),
                                )
                            });
                            tx.instant();
                        }
                        Phase::Move => tx.live_only(),
                        Phase::Up => {
                            s.carry_window = None;
                            let dropped = s.mail.folder_drag.take();
                            if drag.cancelled() || drag.data < 1.0 {
                                return;
                            }
                            let over = |[x, y]: [f32; 2], [left, top, w, h]: [f32; 4]| {
                                (left..left + w).contains(&(x * zoom))
                                    && (top..top + h).contains(&(y * zoom))
                            };
                            if let (Some((point, _)), Some(tabs)) = (dropped, s.mail.tabs_rect)
                                && over(point, tabs)
                            {
                                super::panels::close(s);
                                pin(s, &kept, true);
                            }
                        }
                    }
                },
            )
        } else {
            line.disabled(true)
                .focusable(false)
                .hover(rune::Color::TRANSPARENT)
                .opacity(0.45)
        };
        let glyphs = 1.0 + f32::from(chosen);
        list = list.raw(line, width + 16.0 + glyphs * 24.0, 28.0);
    }
    Some(list)
}

pub(super) fn folder_menu_items(
    s: &State,
    island: &str,
    name: &str,
) -> Vec<(&'static str, bool, super::context_menu::Pick)> {
    let ready = s.ready && s.mail.session.is_some() && !s.mail.busy_for(island);
    let (island, name) = (island.to_owned(), name.to_owned());
    vec![(
        "取消固定",
        ready,
        Box::new(move |s: &mut State, _: &mut rune::Tx| {
            if s.mail.current.as_deref() != Some(island.as_str()) {
                s.mail.cancel_assistant();
            }
            s.mail.activate(Some(island.clone()));
            s.mail.settings_page = false;
            pin(s, &name, false);
        }),
    )]
}

/// Tabs compact: every folder's glyph, and the chosen one's name beside it.
fn folder_tab(
    view: &View<'_>,
    k: &Kit,
    key: String,
    name: String,
    glyph: &'static rune::Icon,
    selected: bool,
    pick: impl Fn(&mut State) + 'static,
) -> El {
    let disabled = view.mail.busy || !view.ready || view.mail.session.is_none();
    let tab = super::tabs::compact(
        k,
        &format!(
            "mail-folders-{}",
            view.mail.current.as_deref().unwrap_or_default()
        ),
        &key,
        (&name, glyph),
        selected,
        disabled,
        view.action(pick),
    );
    super::conversation::goes_on_typing(view, tab)
}

fn list_tools(s: &View<'_>, k: &Kit, pane_w: f32) -> El {
    let b = s.mail.mailbox().unwrap();
    let blocked = s.mail.busy || !s.ready || s.mail.session.is_none();
    let mut body = col().key("mail-folder-body").w_full().gap(8.0);
    // The four everyday boxes and the folders pinned beside them are tabs; every other folder
    // (Notes, Junk, labels, a Sent with a name of its own) waits under Other folders at the end.
    let shown = tab_folders(b);
    let rest = other_folders(b, &shown);
    if shown.len() + rest.len() > 1 {
        let pins = b.status.as_ref().map_or(&[][..], |status| &status.pins);
        let mut folders = row()
            .gap(2.0)
            .center_y()
            .motion(super::tabs::motion())
            .role("tablist")
            .label(tr("文件夹"))
            .focus_group();
        for folder in shown {
            let name = folder.name.clone();
            let mut tab = folder_tab(
                s,
                k,
                format!("mail-folder-{}", folder.name),
                folder_title(folder),
                folder_icon(folder.role.as_deref()),
                b.folder == name,
                move |s| s.mail.folder(name.clone()),
            );
            if pins.contains(&folder.name) {
                let target = super::context_menu::Target::MailFolder {
                    island: s.mail.current.clone().unwrap_or_default(),
                    name: folder.name.clone(),
                };
                tab = tab.on_secondary_press(s.secondary(move |s: &mut State, at, _| {
                    super::context_menu::open(s, target.clone(), at)
                }));
            }
            folders = folders.child(tab);
        }
        let mut line = row()
            .w_full()
            .gap(6.0)
            .center_y()
            .radius(crate::theme::radius::PILL)
            .child(folders.shrink().min_w(0.0).scroll_x())
            .child(el().grow(1.0))
            .on_drawn_layout_tx(s.layout(|s: &mut State, rect, tx| {
                s.mail.tabs_rect = Some(rect);
                tx.live_only();
            }));
        // A folder being carried out of the menu: the row shows it can land here.
        if s.mail.folder_drag.is_some() {
            line = line.fill(k.c.bg_accent.alpha(0.16));
        }
        if !rest.is_empty() {
            // The folder open from the menu shows its name here, as a chosen tab does.
            let open = rest.iter().find(|folder| folder.name == b.folder);
            let anchor = format!(
                "mail-folders-more-{}",
                s.mail.current.as_deref().unwrap_or_default()
            );
            s.motion.mark_mounted_anchor(&anchor);
            let more = folder_tab(
                s,
                k,
                anchor.clone(),
                open.map_or_else(|| tr("其他文件夹"), |folder| folder_title(folder)),
                open.map_or(&super::icons::CHEVRON_DOWN, |folder| {
                    folder_icon(folder.role.as_deref())
                }),
                open.is_some(),
                |s| {
                    s.menu_at = None;
                    s.panel = Some(FOLDERS_MENU.into());
                },
            )
            .role("button")
            .label(tr("其他文件夹"))
            .on_drawn_layout_tx(move |s: &mut State, rect, tx: &mut rune::Tx| {
                s.motion.record_anchor(&anchor, rect);
                tx.live_only();
            });
            line = line.child(more);
        }
        body = body.child(line.key("mail-folder-strip"));
    }
    let search_island = s.mail.current.clone().unwrap_or_default();
    let search_edit_id = search_island.clone();
    let search_key_id = search_island.clone();
    let has_search = !b.search.text.is_empty() || !b.query.is_empty();
    let input = TextInput::new(&b.search)
        .label(tr("搜索邮件"))
        .placeholder(tr("搜索邮件"))
        .on_edit(s.edit(move |s: &mut State| {
            &mut s
                .mail
                .boxes
                .entry(search_edit_id.clone())
                .or_default()
                .search
        }))
        .on_submit(s.tx(|s: &mut State, _| {
            let q = s
                .mail
                .mailbox()
                .map(|b| b.search.text.clone())
                .unwrap_or_default();
            s.mail.search(q);
        }))
        .on_key(move |s: &mut State, event, _| {
            if event.key != rune::Key::Escape {
                return false;
            }
            if s.mail
                .boxes
                .get(&search_key_id)
                .is_some_and(|b| b.search.preedit().is_some())
            {
                return true;
            }
            let has_input = s
                .mail
                .boxes
                .get(&search_key_id)
                .is_some_and(|b| !b.search.text.is_empty() || !b.query.is_empty());
            if !has_input {
                return false;
            }
            if s.mail.current.as_deref() != Some(search_key_id.as_str()) {
                s.mail.cancel_assistant();
            }
            s.mail.activate(Some(search_key_id.clone()));
            s.mail.settings_page = false;
            let needs_refresh = s
                .mail
                .mailbox_mut()
                .map(|b| {
                    let focused = b.search.focused;
                    b.search = rune::TextEdit::new("");
                    b.search.focused = focused;
                    !b.query.is_empty()
                })
                .unwrap_or(false);
            if needs_refresh {
                s.mail.search(String::new());
            }
            true
        });
    let input = if has_search {
        input.trailing(super::panels::search_clear(
            k,
            "mail-search-clear",
            "清空搜索",
            blocked,
            s.action(|s| {
                let needs_refresh = s
                    .mail
                    .mailbox_mut()
                    .map(|b| {
                        let focused = b.search.focused;
                        b.search = rune::TextEdit::new("");
                        b.search.focused = focused;
                        !b.query.is_empty()
                    })
                    .unwrap_or(false);
                if needs_refresh {
                    s.mail.search(String::new());
                }
            }),
        ))
    } else {
        input
    };
    let mut search_bar = row().w_full().gap(4.0).center_y().child(
        crate::theme::search(k, input, b.search.focused)
            .key("mail-search")
            .grow(1.0)
            .min_w(0.0),
    );
    if let Some(pane) = s.mail.current.clone().filter(|_| !has_search && s.docked) {
        let target = super::island_dock::glance::Destination::Mail {
            pane,
            folder: b.folder.clone(),
            filter: b.filter,
        };
        search_bar = search_bar.child(super::island_dock::glance::pin_button(
            s,
            k,
            "mail-bookmark-filter",
            target,
        ));
    }
    body = body.child(search_bar.key("mail-search-row"));
    let empty = b.page().is_none_or(|page| {
        if b.filter == Filter::Starred {
            !page.list.iter().any(|item| item.flagged == Some(true))
        } else {
            page.list.is_empty()
        }
    });
    if !b.pop() {
        let tools = if b.selecting {
            let none = blocked || b.selected.is_empty();
            let all_starred = !b.selected.is_empty()
                && b.selected
                    .iter()
                    .all(|selected_id| b.is_flagged(selected_id));
            let archive_folder = b
                .named("archive")
                .filter(|_| b.role() != Some("archive"))
                .map(str::to_owned);
            let header = row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(
                    small(t("已选 {0} 封", &[&b.selected.len().to_string()]), k)
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(super::panels::beside_chat(
                    s,
                    k,
                    ButtonVariant::Ghost,
                    "mail-select-cancel",
                    "取消",
                    false,
                    s.action(|s| {
                        if let Some(b) = s.mail.mailbox_mut() {
                            b.selecting = false;
                            b.selected.clear();
                        }
                    }),
                ));
            let mut actions = row()
                .w_full()
                .gap(4.0)
                .center_y()
                .child(
                    crate::theme::Button::new(tr("标为已读"))
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Submit)
                        .disabled(none)
                        .on_press(s.action(|s: &mut State| {
                            let ids = ids(s);
                            invoke(s, |scope| MailAction::Mark {
                                scope,
                                ids,
                                seen: Some(true),
                                flagged: None,
                            });
                        }))
                        .build_beside_chat(s, k)
                        .key("mail-mark-true"),
                )
                .child(btn(s, "mail-mark-false", "标为未读", none, k, |s| {
                    let ids = ids(s);
                    invoke(s, |scope| MailAction::Mark {
                        scope,
                        ids,
                        seen: Some(false),
                        flagged: None,
                    });
                }))
                .child(btn(
                    s,
                    "mail-mark-star",
                    if all_starred {
                        "取消标星"
                    } else {
                        "标星"
                    },
                    none,
                    k,
                    move |s| {
                        let ids = ids(s);
                        invoke(s, |scope| MailAction::Mark {
                            scope,
                            ids,
                            seen: None,
                            flagged: Some(!all_starred),
                        });
                    },
                ));
            if let Some(archive) = archive_folder {
                actions =
                    actions.child(btn(s, "mail-select-archive", "归档", none, k, move |s| {
                        let ids = ids(s);
                        let to = archive.clone();
                        invoke(s, |scope| MailAction::Move { scope, ids, to });
                    }));
            }
            actions = actions
                .child(btn(
                    s,
                    "mail-delete",
                    if b.permanent_delete() {
                        "彻底删除"
                    } else {
                        "删除"
                    },
                    none,
                    k,
                    |s| {
                        let result = s.mail.request_delete(ids(s));
                        action_result(s, result);
                    },
                ))
                .child(tool(
                    s,
                    "mail-select-to-chat",
                    "引用摘要到聊天",
                    &super::icons::QUOTE_TEXT,
                    none,
                    k,
                    |s| {
                        let selected_ids = ids(s);
                        if let Some(island) = s.mail.current.clone() {
                            quote_mails_to_chat(s, &island, &selected_ids);
                        }
                        if let Some(b) = s.mail.mailbox_mut() {
                            b.selecting = false;
                            b.selected.clear();
                        }
                    },
                ));
            col()
                .w_full()
                .gap(6.0)
                .child(header)
                .child(actions.flex_wrap())
        } else {
            const STRIP: &str = "mail-filters";
            let iconic = pane_w < 270.0 + (s.font_size - 14.0).max(0.0) * 10.0;
            let mut filters = super::tabs::choices(k, STRIP, "筛选");
            for (filter, label, glyph) in [
                (Filter::All, "全部", &super::icons::GRID2_X2),
                (Filter::Unread, "未读", &super::panels::icons::MAIL),
                (Filter::Read, "已读", &super::icons::CHECK),
                (Filter::Starred, "星标", &super::icons::STAR),
            ] {
                let pick = std::rc::Rc::new(s.action(move |s: &mut State| s.mail.filter(filter)));
                filters = filters.child(super::tabs::named(
                    s,
                    k,
                    STRIP,
                    &format!("mail-filter-{filter:?}"),
                    &tr(label),
                    glyph,
                    iconic,
                    b.filter == filter,
                    blocked,
                    move |s: &mut State| pick(s),
                ));
            }
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(filters)
                .child(el().grow(1.0))
                .child(tool(
                    s,
                    "mail-select",
                    "多选",
                    &super::icons::LIST_CHECKS,
                    blocked || empty,
                    k,
                    |s| {
                        if let Some(b) = s.mail.mailbox_mut() {
                            b.selecting = true;
                            b.selected.clear();
                        }
                    },
                ))
        };
        body = body.child(tools.key("mail-toolbar-row"));
    }
    body
}

fn list(s: &View<'_>, k: &Kit) -> El {
    let b = s.mail.mailbox().unwrap();
    let body = col().w_full().gap(8.);
    let starred_only = b.filter == Filter::Starred;
    let Some(page) = b.page() else {
        if s.mail.error.is_some() {
            return body;
        }
        return body.child(super::loading(k).key("mail-loading").instant_changes());
    };
    let visible_count = if starred_only {
        page.list
            .iter()
            .filter(|item| item.flagged == Some(true))
            .count()
    } else {
        page.list.len()
    };
    if visible_count == 0 && !(starred_only && page.more) {
        let empty_label = if !b.query.is_empty() {
            tr("没有找到匹配的邮件")
        } else if starred_only {
            tr("没有星标邮件")
        } else {
            tr("没有邮件")
        };
        return body.child(
            super::empty_state(s, k, &super::panels::icons::MAIL, &empty_label, true)
                .instant_changes(),
        );
    }
    let list = if visible_count == 0 {
        let empty_label = if !b.query.is_empty() {
            tr("没有找到匹配的邮件")
        } else {
            tr("没有星标邮件")
        };
        super::empty_state(s, k, &super::panels::icons::MAIL, &empty_label, true)
    } else if visible_count > 60 {
        let count = visible_count;
        let current = s.mail.current.clone();
        let settings_page = s.mail.settings_page;
        let docked = s.docked;
        let page_key = b.key();
        let revision = b.revision;
        let row_kit = k.clone();
        let key_current = current.clone();
        let key_page = page_key.clone();
        let row_current = current.clone();
        let row_page = page_key.clone();
        let visible_indices: Option<std::rc::Rc<Vec<usize>>> = starred_only.then(|| {
            std::rc::Rc::new(
                page.list
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, item)| (item.flagged == Some(true)).then_some(idx))
                    .collect(),
            )
        });
        let key_indices = visible_indices.clone();
        let row_indices = visible_indices;
        let row_estimate = 45.0 * (s.font_size / 14.0).clamp(0.85, 1.5);
        super::virtual_column()
            .key("mail-list-rows")
            .w_full()
            .role("list")
            .virtual_rows(
                count,
                row_estimate,
                move |state: &State, i| {
                    let list_idx = match &key_indices {
                        Some(indices) => indices.get(i).copied(),
                        None => Some(i),
                    };
                    let id = list_idx
                        .and_then(|idx| {
                            key_current
                                .as_deref()
                                .and_then(|id| state.mail.boxes.get(id))
                                .and_then(|b| b.pages.get(&key_page))
                                .and_then(|p| p.list.get(idx))
                        })
                        .map(|item| item.id.as_str());
                    std::borrow::Cow::Owned(match id {
                        Some(id) => format!("mail-row-{id}"),
                        None => format!("mail-row-{i}"),
                    })
                },
                move |state: &State, i| {
                    let fallback = MailUi::default();
                    let mut view = View::new(state, row_current.clone(), settings_page, &fallback);
                    view.docked = docked;
                    let Some(list_idx) = (match &row_indices {
                        Some(indices) => indices.get(i).copied(),
                        None => Some(i),
                    }) else {
                        return el();
                    };
                    let Some(item) = view
                        .mail
                        .mailbox()
                        .and_then(|b| b.pages.get(&row_page))
                        .and_then(|p| p.list.get(list_idx))
                    else {
                        return el();
                    };
                    let row_el = mail_row(&view, &row_kit, item);
                    if i > 0 {
                        col()
                            .w_full()
                            .child(crate::theme::hairline(&row_kit))
                            .child(row_el)
                    } else {
                        col().w_full().child(row_el)
                    }
                },
            )
            .virtual_rows_version((
                (current, page_key, b.filter, b.role()),
                (revision, b.list_revision, count),
                (b.selecting, &b.selected),
                (
                    k.dark,
                    s.language.as_str(),
                    docked,
                    settings_page,
                    s.font_size.to_bits(),
                    s.ui_size.to_bits(),
                ),
            ))
    } else {
        // Keep each pane's handlers bound to its mailbox. Page writes and flag changes
        // already bump list_revision, so typing in chat need not rebuild every summary.
        let version = (
            (
                s.mail.session,
                s.mail.settings_page,
                s.docked,
                s.ready,
                s.mail.busy,
                super::conversation::typing(s, super::quota::PHONE),
            ),
            (
                b.revision,
                b.list_revision,
                b.key(),
                b.filter,
                b.role(),
                b.pop(),
            ),
            (b.selecting, &b.selected, visible_count),
            (
                k.dark,
                &k.c,
                &k.ty,
                &s.language,
                chrono::Local::now().date_naive(),
            ),
        );
        let island = s.mail.current.as_deref().unwrap_or_default();
        rune::memo(format!("mail-list-{island}"), version, || {
            super::divided(
                k,
                page.list
                    .iter()
                    .filter(|item| !starred_only || item.flagged == Some(true))
                    .map(|item| mail_row(s, k, item))
                    .collect(),
            )
        })
    };
    let list = if visible_count > 0 {
        crate::theme::card(k)
            .key("mail-messages")
            .px(8.0)
            .py(4.0)
            .child(list)
    } else {
        list
    };
    let mut rows = col().w_full().gap(4.0).instant_changes().child(list);
    if page.more {
        let skip = page.list.len();
        let island = s.mail.current.clone().unwrap_or_default();
        // The list key and revision scope the marker: a new filter, folder or reload asks again.
        let asked = format!("{island}/{}/{}/{skip}", b.key(), b.revision);
        let load = s.action(move |s| s.mail.load_list(skip));
        if s.mail.error.is_some() {
            // A failed page read is not retried by itself; the reader asks again.
            return body.child(rows.child(row().child(text_link(
                s,
                "mail-older-retry",
                tr("重试"),
                s.mail.busy,
                k,
                move |s, _| s.mail.load_list(skip),
            ))));
        }
        rows = rows.child(
            super::parts::spinner(k, 16.0)
                .key("mail-older")
                .role("status")
                .label(tr("正在读取更早的邮件"))
                // Once the end of the list is in view, read the next page.
                .on_drawn_layout_tx(move |s: &mut State, [_, y, _, _], tx| {
                    let near = s
                        .mail_bottoms
                        .get(&island)
                        .is_some_and(|end| y <= end + 200.0);
                    if near
                        && !s.mail.busy_for(&island)
                        && s.mail.session.is_some()
                        && s.mail_older_asked != asked
                    {
                        s.mail_older_asked = asked.clone();
                        load(s);
                    } else {
                        tx.live_only();
                    }
                }),
        );
    }
    body.child(rows)
}

pub(super) fn menu_items(
    s: &State,
    island: &str,
    id: &str,
) -> Vec<(&'static str, bool, super::context_menu::Pick)> {
    let Some(b) = s.mail.boxes.get(island) else {
        return Vec::new();
    };
    let ready = s.ready && s.mail.session.is_some() && !s.mail.busy_for(island);
    let unread = b
        .page()
        .and_then(|page| page.list.iter().find(|item| item.id == id))
        .is_some_and(|item| item.seen == Some(false));
    let flagged = b.is_flagged(id);
    let bind = |s: &mut State, island: &str| {
        if s.mail.current.as_deref() != Some(island) {
            s.mail.cancel_assistant();
        }
        s.mail.activate(Some(island.to_owned()));
        s.mail.settings_page = false;
    };
    let mut items: Vec<(&'static str, bool, super::context_menu::Pick)> = Vec::new();
    if !b.pop() {
        {
            let (island, id) = (island.to_owned(), id.to_owned());
            let mark_seen = unread;
            items.push((
                if unread {
                    "标为已读"
                } else {
                    "标为未读"
                },
                ready,
                Box::new(move |s: &mut State, _: &mut rune::Tx| {
                    bind(s, &island);
                    let ids = vec![id.clone()];
                    invoke(s, |scope| MailAction::Mark {
                        scope,
                        ids,
                        seen: Some(mark_seen),
                        flagged: None,
                    });
                }),
            ));
        }
        {
            let (island, id) = (island.to_owned(), id.to_owned());
            items.push((
                if flagged { "取消标星" } else { "标星" },
                ready,
                Box::new(move |s: &mut State, _: &mut rune::Tx| {
                    bind(s, &island);
                    let ids = vec![id.clone()];
                    invoke(s, |scope| MailAction::Mark {
                        scope,
                        ids,
                        seen: None,
                        flagged: Some(!flagged),
                    });
                }),
            ));
        }
        if let Some(archive) = b
            .named("archive")
            .filter(|_| b.role() != Some("archive"))
            .map(str::to_owned)
        {
            let (island, id) = (island.to_owned(), id.to_owned());
            items.push((
                "归档",
                ready,
                Box::new(move |s: &mut State, _: &mut rune::Tx| {
                    bind(s, &island);
                    let ids = vec![id.clone()];
                    let to = archive.clone();
                    invoke(s, |scope| MailAction::Move { scope, ids, to });
                }),
            ));
        }
    }
    {
        let (island, id) = (island.to_owned(), id.to_owned());
        items.push((
            "引用摘要到聊天",
            s.ready && (s.backend_session.is_some() || s.fixture),
            Box::new(move |s: &mut State, _: &mut rune::Tx| {
                quote_mails_to_chat(s, &island, std::slice::from_ref(&id));
            }),
        ));
    }
    let (island, id) = (island.to_owned(), id.to_owned());
    items.push((
        if b.permanent_delete() {
            "彻底删除"
        } else {
            "删除"
        },
        ready,
        Box::new(move |s: &mut State, _: &mut rune::Tx| {
            bind(s, &island);
            let result = s.mail.request_delete(vec![id.clone()]);
            action_result(s, result);
        }),
    ));
    items
}

fn star_color(k: &Kit) -> rune::Color {
    crate::theme::parse(crate::theme::palette::AMBER_400).unwrap_or(k.c.text_accent)
}

fn star_button(s: &View<'_>, k: &Kit, key: String, id: String, flagged: bool, blocked: bool) -> El {
    let tip = tr(if flagged { "取消标星" } else { "标星" });
    let glyph = if flagged {
        rune::icon(&super::icons::STAR, 14.0).color(star_color(k))
    } else {
        let ink = crate::theme::control_line(k, k.c.text_muted.alpha(0.55));
        rune::icon(&super::icons::STAR_EDGE, 14.0).color(ink)
    };
    let button = super::icon_key::keeps_typing(el(), super::quota::PHONE)
        .key(key)
        .size(24.0, 24.0)
        .center()
        .radius(crate::theme::radius::SM)
        .hover(crate::theme::hover_fill(k))
        .role("button")
        .label(tip.clone())
        .help(tip)
        .focusable(true)
        .focus_halo(k, crate::theme::radius::SM)
        .child(glyph.a11y_hidden());
    if blocked {
        button.aria_disabled(true).opacity(0.45)
    } else {
        button.on_press(s.action(move |s: &mut State| {
            let ids = vec![id.clone()];
            invoke(s, |scope| MailAction::Mark {
                scope,
                ids,
                seen: None,
                flagged: Some(!flagged),
            });
        }))
    }
}

fn quote_mails_to_chat(s: &mut State, island: &str, ids: &[String]) {
    let Some(b) = s.mail.boxes.get(island) else {
        return;
    };
    let mut blocks = Vec::new();
    for id in ids {
        let summary = b
            .page()
            .and_then(|page| page.list.iter().find(|row| &row.id == id))
            .or_else(|| {
                b.pages
                    .iter()
                    .filter(|(key, _)| key.split('\0').next() == Some(b.folder.as_str()))
                    .find_map(|(_, page)| page.list.iter().find(|row| &row.id == id))
            });
        let letter = b.letter.as_ref().filter(|l| &l.id == id);
        let subject = letter
            .and_then(|l| l.subject.as_deref())
            .or_else(|| summary.and_then(|m| m.subject.as_deref()))
            .filter(|t| !t.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| tr("（无主题）"));
        let who = letter
            .and_then(|l| l.from.as_deref())
            .or_else(|| {
                summary.and_then(|m| {
                    if b.role() == Some("sent") {
                        m.to.as_deref()
                    } else {
                        m.from.as_deref()
                    }
                })
            })
            .map(display_name)
            .unwrap_or_default();
        let date = letter
            .and_then(|l| l.date.as_deref())
            .or_else(|| summary.and_then(|m| m.date.as_deref()));
        let time = when(date, &s.language, true);
        let mut lines = vec![subject];
        let meta = [who.as_str(), time.as_str()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\u{2003}");
        if !meta.is_empty() {
            lines.push(meta);
        }
        if let Some(l) = letter {
            let (raw, _) = l.shown_text(!PAGES);
            let snippet: String = raw
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(240)
                .collect();
            if !snippet.is_empty() {
                lines.push(snippet);
            }
        }
        blocks.push(lines.join("\n"));
    }
    if blocks.is_empty() {
        return;
    }
    let name = island_name(s, island);
    super::island_dock::show_workbench(s, island);
    let mut lines = blocks[0].lines();
    let card = super::source_card::summary(
        "mail",
        lines.next().unwrap_or(&name),
        lines.next().unwrap_or(&name),
    );
    super::widget::stage_card(s, &name, &blocks.join("\n\n"), Some(card));
}

fn mail_row(s: &View<'_>, k: &Kit, item: &Summary) -> El {
    let b = s.mail.mailbox().unwrap();
    let id = item.id.clone();
    let island = s.mail.current.clone().unwrap();
    let folder = b.folder.clone();
    let open_id = id.clone();
    let menu_target = super::context_menu::Target::Mail {
        island: island.clone(),
        id: id.clone(),
    };
    let reference = MailRef {
        island,
        folder,
        id: id.clone(),
    };
    let unread = item.seen == Some(false);
    let leading = if b.selecting {
        Checkbox::new(b.selected.contains(&id))
            .label(tr("选择邮件"))
            .hide_label()
            .build(k)
    } else {
        // `.mail-dot`: an 8pt slot that lines every name up, holding the unread dot.
        el().w(8.0)
            .center()
            .children(unread.then(|| super::badge::dot(tr("未读"), k)))
    };
    let who = if b.role() == Some("sent") {
        item.to.as_deref()
    } else {
        item.from.as_deref()
    }
    .map(display_name)
    .filter(|who| !who.is_empty())
    .unwrap_or_else(|| "—".into());
    let subject = item
        .subject
        .clone()
        .filter(|subject| !subject.is_empty())
        .unwrap_or_else(|| tr("（无主题）"));
    let label = format!("{who}, {subject}");
    let chip_subject = subject.clone();
    let line = list_line(
        k,
        44.0,
        Some(leading),
        row_title(who, k, unread),
        Some(row_subtitle(subject, k, unread)),
    )
    .child(small(when(item.date.as_deref(), &s.language, false), k))
    .key(format!("mail-message-{id}"))
    .role("button")
    .label(label)
    .focusable(true)
    .preserve_focus_on_press(super::conversation::typing(s, super::quota::PHONE))
    .focus_halo(k, crate::theme::radius::MD)
    .press_scale(0.985);
    let line = line
        .on_press(s.action(move |s: &mut State| {
            if let Some(b) = s.mail.mailbox_mut().filter(|b| b.selecting) {
                if !b.selected.remove(&open_id) {
                    b.selected.insert(open_id.clone());
                }
            } else {
                if let Some(island) = s.mail.current.clone() {
                    s.edits.insert(
                        format!("{LAST_LETTER_PREFIX}{island}"),
                        rune::TextEdit::new(&open_id),
                    );
                }
                s.mail.read(open_id.clone());
                open_card(s);
            }
        }))
        .on_secondary_press(s.secondary(move |s: &mut State, at, _| {
            super::context_menu::open(s, menu_target.clone(), at)
        }));
    if b.selecting {
        return line;
    }
    let line = line
        .touch_drag_axis(true)
        .on_drag(s.drag(move |s: &mut State, drag, tx| {
            let loc = super::chat_drop::locate(s, drag, tx);
            match drag.phase {
                Phase::Down => {
                    drag.data = 0.0;
                }
                Phase::Move => {
                    if drag.data >= 1.0 || drag.dx.hypot(drag.dy) > 6.0 {
                        if drag.data < 1.0 {
                            drag.data = 1.0;
                            s.mail.dragging = Some(reference.clone());
                        }
                        super::chat_drop::track_cross(s, loc.workbench, drag, |s| {
                            Some(super::chat_drop::Item::Letter(
                                reference.clone(),
                                s.mail.scope()?,
                            ))
                        });
                        s.carry_window = Some(loc.owner);
                        s.mail.drag_chip = Some((loc.chip, chip_subject.clone()));
                        tx.instant();
                    } else {
                        tx.live_only();
                    }
                }
                Phase::Up => {
                    s.mail.dragging = None;
                    s.mail.drag_chip = None;
                    s.carry_window = None;
                    if drag.data < 1.0 {
                        return;
                    }
                    let target = (!drag.cancelled()).then_some(loc.workbench).flatten();
                    super::chat_drop::finish(s, target, tx);
                }
            }
        }));
    if b.pop() {
        return line;
    }
    let blocked = s.mail.busy || !s.ready || s.mail.session.is_none();
    let flagged = item.flagged == Some(true);
    row()
        .w_full()
        .center_y()
        .gap(2.0)
        .child(line.grow(1.0).min_w(0.0))
        .child(star_button(
            s,
            k,
            format!("mail-star-{id}"),
            id,
            flagged,
            blocked,
        ))
}

/// The letter being carried: a small chip under the pointer, above everything else.
pub(crate) fn drag_chip(s: &State, k: &Kit, width: f32) -> Option<[El; 2]> {
    let plain = |glyph| rune::icon(glyph, 15.0).color(k.c.text_accent);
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

fn letter_tools(s: &View<'_>, k: &Kit, width: f32) -> El {
    let b = s.mail.mailbox().unwrap();
    let l = b.letter.as_ref().unwrap();
    let blocked = s.mail.busy || !s.ready || s.mail.session.is_none();
    let drafts = b.role() == Some("drafts");
    let elsewhere = drafts && (!l.attachments.is_empty() || l.truncated || !l.bcc.is_empty());
    let mut tools: Vec<FootTool> = Vec::new();
    if !elsewhere {
        tools.push(FootTool {
            key: "mail-letter-reply",
            labels: [match (s.mail.compose().is_some(), drafts) {
                (true, _) => "继续草稿",
                (false, true) => "继续写",
                (false, false) => "回复",
            }; 2],
            glyph: if drafts {
                &super::panels::icons::PENCIL
            } else {
                &super::icons::REPLY
            },
            disabled: blocked,
            help: None,
            action: Box::new(|s| {
                let result = s.mail.reply();
                action_result(s, result);
            }),
        });
        if !drafts && s.mail.compose().is_none() {
            if MailState::can_reply_all(l) {
                tools.push(FootTool {
                    key: "mail-letter-reply-all",
                    labels: ["全部回复"; 2],
                    glyph: &super::icons::USERS,
                    disabled: blocked,
                    help: None,
                    action: Box::new(|s| {
                        let result = s.mail.reply_all();
                        action_result(s, result);
                    }),
                });
            }
            tools.push(FootTool {
                key: "mail-letter-forward",
                labels: ["转发"; 2],
                glyph: &super::icons::ARROW_RIGHT,
                disabled: blocked,
                help: None,
                action: Box::new(|s| {
                    let result = s.mail.forward();
                    action_result(s, result);
                }),
            });
        }
    }
    if !b.pop() {
        let role = b.role();
        let to = |to: String| -> Box<dyn Fn(&mut State)> {
            Box::new(move |s| {
                let ids = ids(s);
                let to = to.clone();
                invoke(s, |scope| MailAction::Move { scope, ids, to });
            })
        };
        if let Some(archive) = b.named("archive").filter(|_| role != Some("archive")) {
            tools.push(FootTool {
                key: "mail-archive",
                labels: ["归档"; 2],
                glyph: &super::icons::ARCHIVE,
                disabled: blocked,
                help: None,
                action: to(archive.to_owned()),
            });
        }
        if role == Some("junk") {
            tools.push(FootTool {
                key: "mail-not-junk",
                labels: ["不是垃圾邮件", "收件箱"],
                glyph: &super::icons::INBOX,
                disabled: blocked,
                help: None,
                action: to("INBOX".to_owned()),
            });
        } else if let Some(junk) = b.named("junk") {
            tools.push(FootTool {
                key: "mail-junk",
                labels: ["标为垃圾邮件", "垃圾邮件"],
                glyph: &super::icons::TRIANGLE_ALERT,
                disabled: blocked,
                help: None,
                action: to(junk.to_owned()),
            });
        }
    }
    tools.push(FootTool {
        key: "mail-delete",
        labels: if b.permanent_delete() {
            ["彻底删除", "彻底删除"]
        } else {
            ["删除", "删除"]
        },
        glyph: &super::icons::TRASH_2,
        disabled: blocked,
        help: None,
        action: Box::new(|s| {
            let result = s.mail.request_delete(ids(s));
            action_result(s, result);
        }),
    });
    let reference = MailRef {
        island: s.mail.current.clone().unwrap(),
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
    tools.push(FootTool {
        key: "mail-to-chat",
        labels: ["带到当前聊天", "带到聊天"],
        glyph: &super::icons::PAPERCLIP,
        disabled: blocked
            || s.mail.transfer_needs_retry
            || !s.attachments_ready()
            || s.attachment_scope().is_none(),
        help: to_chat_help,
        action: Box::new(move |s| to_chat(s, reference.clone())),
    });
    let keys = foot_row(
        s,
        k,
        width,
        (!elsewhere).then_some("mail-letter-reply"),
        tools,
    );
    if elsewhere {
        col()
            .gap(6.0)
            .child(note(
                tr("这份草稿带附件、密送或太长，请在原来的邮箱里接着写"),
                k,
            ))
            .child(keys)
    } else {
        keys
    }
}

const LETTER_CACHE_CAP: usize = 32;

struct ParsedLetterText {
    content: String,
    links: Vec<(std::ops::Range<usize>, String)>,
}

struct CachedLetterBody {
    body: std::sync::Arc<str>,
    plain: ParsedLetterText,
    has_quote: bool,
    quoted: Option<ParsedLetterText>,
}

type LetterCacheKey = (String, bool, u64, usize);

fn cached_letter_text(
    letter_id: &str,
    show_quote: bool,
    shown: &str,
) -> std::sync::Arc<CachedLetterBody> {
    let (h, len) = super::str_cache_key(shown);
    let key = (letter_id.to_owned(), show_quote, h, len);
    LETTER_TEXT_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(cached) = cache.get(&key)
            && cached.body.as_ref() == shown
        {
            return std::sync::Arc::clone(cached);
        }
        let (plain_raw, quoted_raw) = split_quote(shown);
        let has_quote = !quoted_raw.is_empty();
        let parsed = std::sync::Arc::new(CachedLetterBody {
            body: std::sync::Arc::from(shown),
            plain: parse_letter_text(plain_raw.trim_end_matches(['\r', '\n'])),
            has_quote,
            quoted: (show_quote && has_quote).then(|| parse_letter_text(&quoted_raw)),
        });
        cache.insert(key, std::sync::Arc::clone(&parsed), 0);
        parsed
    })
}

thread_local! {
    static LETTER_TEXT_CACHE: std::cell::RefCell<
        super::BoundedCache<LetterCacheKey, std::sync::Arc<CachedLetterBody>>,
    > = std::cell::RefCell::new(super::BoundedCache::with_cap(LETTER_CACHE_CAP));
}

pub(super) fn clear_cache() {
    LETTER_TEXT_CACHE.with(|cache| cache.borrow_mut().clear());
}

fn parse_letter_text(text: &str) -> ParsedLetterText {
    static URLS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let urls = URLS.get_or_init(|| regex::Regex::new(r#"https?://[^\s<>"]+"#).unwrap());
    let mut content = String::new();
    let mut links = Vec::new();
    let mut previous = 0;
    for found in urls.find_iter(text) {
        let raw = found
            .as_str()
            .trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']']);
        let Ok(url) = url::Url::parse(raw) else {
            continue;
        };
        if url.host_str().is_none() || !url.username().is_empty() || url.password().is_some() {
            continue;
        }
        content.push_str(&text[previous..found.start()]);
        let start = content.len();
        content.push_str(&url[url::Position::BeforeHost..url::Position::AfterPort]);
        if url.path().len() > 1 || url.query().is_some() {
            content.push_str("/…");
        }
        let end = content.len();
        links.push((start..end, raw.to_owned()));
        previous = found.start() + raw.len();
    }
    content.push_str(&text[previous..]);
    ParsedLetterText { content, links }
}

fn render_parsed_letter_text(parsed: &ParsedLetterText, k: &Kit, color: rune::Color) -> El {
    let spans: Vec<rune::Span> = parsed
        .links
        .iter()
        .map(|(range, _)| {
            rune::Span::new(range.start, range.end)
                .color(k.c.text_accent)
                .underline(k.c.text_accent)
        })
        .collect();
    let body = rune::rich(parsed.content.clone(), spans)
        .font(crate::theme::font(k, 13.0, 400.0))
        .color(color)
        .wrap_anywhere()
        .selectable(true)
        .on_link(|s: &mut State, url, _| s.dispatch(Action::OpenUrl(url.to_owned())));
    parsed.links.iter().fold(body, |body, (range, raw)| {
        body.link(rune::Link::new(range.clone(), raw.clone()).help(raw.clone()))
    })
}

/// Mail dates arrive in UTC; the list shows today's time or the day, the letter both.
pub(super) fn when(raw: Option<&str>, language: &str, full: bool) -> String {
    let raw = raw.unwrap_or("");
    let Ok(at) = chrono::DateTime::parse_from_rfc3339(raw) else {
        return raw.to_owned();
    };
    let at = at.with_timezone(&chrono::Local);
    let today = at.date_naive() == chrono::Local::now().date_naive();
    if full {
        format!(
            "{} {}",
            super::written_day(at.date_naive(), language, true),
            at.format("%H:%M")
        )
    } else if today {
        at.format("%H:%M").to_string()
    } else {
        super::written_day(at.date_naive(), language, false)
    }
}

// A native HTML view scrolls independently. Bound its siblings so a long recipient
// or attachment list cannot push the entire message out of the window.
fn letter_section(k: &Kit, group: El, inline_html: bool, limit: f32) -> El {
    if inline_html {
        super::parts::bare_dialog_scroll(
            k,
            group
                .max_h(limit)
                .min_h(44.0)
                .shrink()
                .scroll(rune::ScrollSpec {
                    stick_bottom: false,
                }),
        )
    } else {
        group
    }
}

fn letter_heading(l: &Letter, language: &str, star: Option<El>, inline_html: bool, k: &Kit) -> El {
    use super::reader;
    let subject = l
        .subject
        .clone()
        .filter(|subject| !subject.trim().is_empty())
        .unwrap_or_else(|| tr("（无主题）"));
    let date = when(l.date.as_deref(), language, true);
    let mut rows = vec![
        row()
            .key("mail-head")
            .w_full()
            .center_y()
            .min_h(36.0)
            .py(4.0)
            .gap(8.0)
            .flex_wrap()
            .child(
                text(subject)
                    .font(crate::theme::font(k, 15.0, 600.0))
                    .color(k.c.text_base)
                    .grow(1.0)
                    .min_w(164.0)
                    .wrap_anywhere()
                    .selectable(true),
            )
            .child(
                row()
                    .center_y()
                    .gap(6.0)
                    .children((!date.is_empty()).then(|| small(date, k).shrink()))
                    .children(star),
            ),
    ];
    let label_width = address_label_width(k, ["发件人", "收件人", "抄送"]);
    for (key, label, address) in [
        ("mail-from", "发件人", l.from.clone().unwrap_or_default()),
        ("mail-to", "收件人", l.to.join(", ")),
        ("mail-cc", "抄送", l.cc.join(", ")),
    ] {
        if !address.trim().is_empty() {
            rows.push(
                reader::fact_with_width(k, label, reader::value(k, address), label_width).key(key),
            );
        }
    }
    let fields =
        letter_section(k, super::grouped(k, rows), inline_html, 184.0).key("mail-envelope");
    col()
        .w_full()
        .gap(12.0)
        .key(format!("mail-letter-{}", l.id))
        .child(fields)
}

fn message_card(k: &Kit, body: Option<El>, files: Vec<El>, inline_html: bool) -> Option<El> {
    if body.is_none() && files.is_empty() {
        return None;
    }
    let mut card = crate::theme::card(k).key("mail-reading-card").px(10.0);
    if inline_html {
        card = card.grow(1.0);
    }
    if let Some(body) = body {
        card = card.child(body);
        if !files.is_empty() {
            card = card.child(crate::theme::hairline(k).key("mail-attachment-divider"));
        }
    }
    if !files.is_empty() {
        let list = super::divided(k, files).py(4.0);
        card = card.child(letter_section(k, list, inline_html, 96.0).key("mail-attachments"));
    }
    Some(card)
}

fn letter_body(k: &Kit, mut content: El, truncated: bool) -> El {
    if truncated {
        content = content.child(note(tr("邮件正文过长，当前只显示部分内容。"), k));
    }
    // Keep text selection and the moving quote above the attachment rows.
    content
        .key("mail-letter")
        .w_full()
        .py(10.0)
        .gap(8.0)
        .clip_rounded(0.0)
}

fn letter_text(
    l: &Letter,
    (shown, truncated): (&str, bool),
    expanded: bool,
    toggle: impl Fn(&mut State) + 'static,
    k: &Kit,
) -> Option<El> {
    if shown.trim().is_empty() && !truncated {
        return None;
    }
    let parsed = cached_letter_text(&l.id, expanded, shown);
    let mut letter = col();
    let has_plain = !parsed.plain.content.trim().is_empty();
    if has_plain {
        letter = letter.child(render_parsed_letter_text(&parsed.plain, k, k.c.text_base));
    }
    if parsed.has_quote {
        if has_plain {
            letter = letter.child(crate::theme::hairline(k));
        }
        letter = letter.child(
            super::quiet_disclosure(k, "mail-toggle-quote", tr("引用的原文"), expanded)
                .px(0.0)
                .on_press(toggle),
        );
        if let Some(quoted) = &parsed.quoted {
            letter = letter.child(render_parsed_letter_text(quoted, k, k.c.text_muted));
        }
    }
    Some(letter_body(k, letter, truncated))
}

fn part_row(part: &Part, k: &Kit) -> El {
    list_line_static(
        32.0,
        Some(file_mark(&part.name, k)),
        row_title(part.name.clone(), k, false),
        Some(row_subtitle(size_label(part.size), k, false)),
    )
}

/// A saved letter can be read without binding a view to the currently active mailbox.
pub(super) fn chat_letter(l: &Letter, language: &str, expanded: bool, k: &Kit) -> El {
    let content = letter_text(
        l,
        (&l.text, l.truncated),
        expanded,
        |s| {
            if let Some(p) = &mut s.source_preview {
                p.toggle_quote();
            }
        },
        k,
    );
    let rows = l.attachments.iter().map(|p| part_row(p, k)).collect();
    letter_heading(l, language, None, false, k).children(message_card(k, content, rows, false))
}

fn letter(s: &View<'_>, k: &Kit) -> El {
    let b = s.mail.mailbox().unwrap();
    let l = b.letter.as_ref().unwrap();
    let blocked = s.mail.busy || !s.ready || s.mail.session.is_none();
    let star = (!b.pop()).then(|| {
        star_button(
            s,
            k,
            "mail-letter-star".into(),
            l.id.clone(),
            b.is_flagged(&l.id),
            blocked,
        )
    });
    let inline_html = l.html && PAGES;
    let mut body = letter_heading(l, &s.language, star, inline_html, k);
    let content = if inline_html {
        body = body.grow(1.0).min_h(0.0);
        let page = col().child(super::content::mail(
            s,
            k,
            s.mail.current.as_deref().unwrap(),
        ));
        // Leave room for the native page, its optional selection row and the card insets.
        let min_height = 100.0
            + if s.selection_bar.is_empty() {
                0.0
            } else {
                36.0
            };
        Some(
            letter_body(k, page, l.truncated)
                .grow(1.0)
                .min_h(min_height),
        )
    } else {
        letter_text(
            l,
            l.shown_text(!PAGES),
            b.show_quote,
            s.action(|s: &mut State| {
                if let Some(b) = s.mail.mailbox_mut() {
                    b.show_quote = !b.show_quote;
                }
            }),
            k,
        )
    };
    let rows = l
        .attachments
        .iter()
        .enumerate()
        .map(|(index, part)| {
            let id = l.id.clone();
            let mut line = part_row(part, k);
            {
                let id = id.clone();
                let name = part.name.clone();
                let key = super::icon_key::icon_key(
                    format!("mail-download-part-{index}"),
                    tr("下载到这台设备"),
                    &super::icons::DOWNLOAD,
                    28.0,
                    k,
                    super::icon_key::Look::default().disabled(blocked),
                    |_| {},
                );
                line = line.child(if blocked {
                    key
                } else {
                    key.on_press(s.tx(move |s: &mut State, tx| {
                        if let Some(scope) = s.mail.scope().filter(|scope| scope.address.is_some())
                        {
                            crate::desktop::downloads::request_mail(
                                s,
                                scope,
                                id.clone(),
                                index,
                                &name,
                                tx,
                            );
                        }
                    }))
                });
            }
            line.child(tool(
                s,
                format!("mail-save-part-{index}"),
                "存到主服务器",
                &super::panels::icons::SERVER,
                blocked,
                k,
                move |s| {
                    let id = id.clone();
                    invoke(s, |scope| MailAction::SaveAttachment { scope, id, index });
                },
            ))
        })
        .collect();
    body.children(message_card(k, content, rows, inline_html))
        .children(s.hooks.decorators().mail_client_letter_strip(s, k))
}

fn settings(s: &View<'_>, k: &Kit) -> El {
    let b = s.mail.mailbox().unwrap();
    let id = s.mail.current.clone().unwrap();
    let name_id = id.clone();
    let signature_id = id.clone();
    let blocked = s.mail.busy || !s.ready || s.mail.session.is_none();
    let mut rows = Vec::new();
    if let Some(name) = s
        .islands
        .iter()
        .find(|island| island["id"] == id)
        .and_then(super::connector_widget::name)
    {
        rows.push(super::field::field(
            k,
            tr("邮箱挂件名"),
            false,
            copy(name, k),
        ));
    }
    // Each under its name: two empty boxes say nothing of what goes in them.
    rows.push(super::field::field(
        k,
        tr("发件人名称"),
        false,
        crate::theme::well(
            k,
            TextInput::new(&b.name)
                .label(tr("发件人名称"))
                .width(None)
                .disabled(blocked)
                .on_edit(s.edit(move |s: &mut State| {
                    &mut s.mail.boxes.entry(name_id.clone()).or_default().name
                }))
                .on_submit(s.tx(|s: &mut State, _| save_mail_settings(s)))
                .plain()
                .build(k),
            b.name.focused,
        )
        .key("mail-sender-name"),
    ));
    rows.push(super::field::field(
        k,
        tr("签名"),
        false,
        crate::view::parts::Textarea::new(&b.signature)
            .label(tr("签名"))
            .rows(3)
            .disabled(blocked)
            .on_edit(s.edit(move |s: &mut State| {
                &mut s
                    .mail
                    .boxes
                    .entry(signature_id.clone())
                    .or_default()
                    .signature
            }))
            .build(k)
            .key("mail-signature"),
    ));
    // Under the two fields it saves: the folder boxes and the switch below save themselves.
    let dirty = !mail_settings_changes(b).is_empty();
    rows.push(btn(
        s,
        "mail-save-settings",
        "保存邮箱设置",
        blocked || !dirty,
        k,
        save_mail_settings,
    ));
    if !b.pop() {
        let mut roles = row().gap(5.0).flex_wrap();
        // Only the roles that can become tabs: a box for any other would change nothing.
        for role in &TAB_ROLES[1..] {
            let role = role.to_string();
            let key = format!("mail-role-{role}");
            let selected = b.setting_roles.contains(&role);
            let label = tr(role_name(&role));
            roles = roles.child(
                Checkbox::new(selected)
                    .label(label)
                    .disabled(blocked)
                    .on_toggle(s.action(move |s: &mut State| {
                        if let Some(b) = s.mail.mailbox_mut() {
                            if b.setting_roles.contains(&role) {
                                b.setting_roles.retain(|r| r != &role);
                            } else {
                                b.setting_roles.push(role.clone());
                                b.setting_roles.sort_by_key(|role| {
                                    ROLES
                                        .iter()
                                        .position(|name| *name == role.as_str())
                                        .unwrap_or(ROLES.len())
                                });
                            }
                        }
                        if s.mail.settings_page {
                            save_mail_settings(s);
                        }
                    }))
                    .build(k)
                    .key(key),
            );
        }
        rows.push(
            col()
                .w_full()
                .gap(4.0)
                .child(copy(tr("挂件里显示"), k))
                .child(roles),
        );
        rows.push(
            crate::theme::Toggle::new(b.unread_only)
                .label(tr("只显示未读"))
                .disabled(blocked)
                .on_toggle(s.action(|s: &mut State| {
                    if let Some(b) = s.mail.mailbox_mut() {
                        b.unread_only = !b.unread_only;
                    }
                    if s.mail.settings_page {
                        save_mail_settings(s);
                    }
                }))
                .build(k)
                .key("mail-unread-only"),
        );
    }
    rows.push(mailbox_grants(s, k, blocked));
    rows.push(
        row()
            .gap(6.0)
            .flex_wrap()
            .child(btn(
                s,
                "mail-login-again",
                "重新登录",
                blocked,
                k,
                begin_relogin,
            ))
            .child(btn(s, "mail-logout", "退出登录", blocked, k, |s| {
                if let Some(scope) = s.mail.scope() {
                    s.mail.confirmation = Some(Confirmation::Logout(scope));
                }
            })),
    );
    super::divided(k, rows).gap(3.5)
}

fn mail_settings_changes(b: &Mailbox) -> serde_json::Map<String, serde_json::Value> {
    let mut settings = serde_json::Map::new();
    let Some(previous) = b.status.as_ref() else {
        return settings;
    };
    if b.name.text.trim() != previous.name.as_str() {
        settings.insert("name".into(), json!(b.name.text));
    }
    if b.signature.text != previous.signature {
        settings.insert("signature".into(), json!(b.signature.text));
    }
    if !b.pop() {
        let changed = previous.folders.as_ref().map_or_else(
            || {
                b.setting_roles
                    .iter()
                    .map(String::as_str)
                    .ne(ROLES.iter().copied())
            },
            |roles| roles != &b.setting_roles,
        );
        if changed {
            settings.insert("folders".into(), json!(b.setting_roles));
        }
        if b.unread_only != previous.unread_only {
            settings.insert("unread_only".into(), json!(b.unread_only));
        }
    }
    settings
}

fn save_mail_settings(s: &mut State) {
    if s.mail.owner_busy() || !s.ready || s.mail.session.is_none() {
        return;
    }
    let Some(b) = s.mail.mailbox() else { return };
    let settings = mail_settings_changes(b);
    if !settings.is_empty() {
        invoke(s, |scope| MailAction::Settings {
            scope,
            settings: serde_json::Value::Object(settings),
        });
    }
}

/// Who may use the mailbox: folded away, and open, a table with a switch for every Bot.
fn mailbox_grants(s: &View<'_>, k: &Kit, blocked: bool) -> El {
    let open = s.mail.grants_open;
    let table = col()
        .w_full()
        .radius(crate::theme::radius::MD)
        .fill(crate::theme::lifted_fill(k))
        .child(
            super::disclosure_head(k, "mail-grants", tr("允许哪些 Bot 使用这个邮箱"), open)
                .on_press(s.action(|s: &mut State| {
                    s.mail.grants_open = !s.mail.grants_open;
                })),
        );
    if !open {
        return table;
    }
    let allowed = s
        .mail
        .mailbox()
        .and_then(|b| b.status.as_ref())
        .and_then(|status| status.bots.as_ref());
    let rows = s
        .work_bots()
        .filter(|bot| bot["provider"] != "room")
        .filter_map(|bot| {
            let id = bot["id"].as_str()?.to_owned();
            let allowed = allowed?;
            let on = allowed.contains(&id);
            let key = format!("mail-grant-{id}");
            let switch = crate::theme::Toggle::new(on)
                .label(bot["name"].as_str().unwrap_or("Bot"))
                .disabled(blocked)
                .on_toggle(s.action(move |s: &mut State| {
                    let bot = id.clone();
                    invoke(s, |scope| MailAction::Grant {
                        scope,
                        bot,
                        on: !on,
                    });
                }))
                .build(k)
                .key(key);
            Some(
                row()
                    .w_full()
                    .min_h(36.0)
                    .center_y()
                    .child(switch.grow(1.0)),
            )
        })
        .collect();
    table
        .children(allowed.is_none().then(|| {
            el().px(10.0)
                .py(8.0)
                .child(note(tr("请更新主服务器后查看和修改邮箱的 Bot 授权。"), k))
        }))
        .child(crate::theme::hairline(k))
        .child(
            col()
                .w_full()
                .fill(crate::theme::well_fill(k))
                .child(super::divided(k, rows).px(10.0)),
        )
        .child(el().px(10.0).py(8.0).child(note(
            tr("授权不取消原有审批。Bot 发信、移动、删除仍按审批规则等待批准。"),
            k,
        )))
}

fn confirming_mailbox(state: &State) -> Option<&str> {
    state
        .mail
        .current
        .as_deref()
        .filter(|id| {
            state
                .mail
                .ui_for(id)
                .is_some_and(|ui| ui.confirmation.is_some())
        })
        .or_else(|| {
            state
                .mail
                .uis
                .iter()
                .find(|(_, ui)| ui.confirmation.is_some())
                .map(|(id, _)| id.as_str())
        })
}

fn confirmation<'a>(state: &'a State, fallback: &'a MailUi) -> Option<View<'a>> {
    let id = confirming_mailbox(state)?.to_owned();
    let settings = state.mail.ui_for(&id)?.settings_page;
    Some(View::new(state, Some(id), settings, fallback))
}

/// Nobody has read this mailbox yet, so a question about it waits for nothing but that read. It
/// can take long behind another mailbox, and holds back only the key that acts, not the way out.
fn first_read(s: &View<'_>) -> bool {
    s.mail.busy && s.mail.mailbox().is_none_or(|b| b.status.is_none())
}

pub(super) fn dismiss_confirm(state: &mut State) {
    if let Some(view) = confirmation(state, &MailUi::default())
        && (!view.mail.busy || first_read(&view))
    {
        view.action(|s| s.mail.confirmation = None)(state);
    }
}

/// Whether the open question is to delete a mailbox. It is asked in the workbench, as the dialogs
/// of the rail are.
/// These two questions come from the widget, even when a letter is open elsewhere.
pub(super) fn widget_question(s: &State) -> Option<(&str, bool)> {
    let id = confirming_mailbox(s)?;
    let ui = s.mail.ui_for(id)?;
    match ui.confirmation {
        Some(Confirmation::DeleteMailbox(_)) => Some((id, ui.question_from_header)),
        Some(Confirmation::MakeBot(_)) if ui.question_from_header => Some((id, true)),
        _ => None,
    }
}

/// The confirmation a mailbox is waiting on, as ConfirmDialog over the whole window.
pub(super) fn confirm_layer(state: &State, k: &Kit, view: [f32; 2], reduced: bool) -> Vec<El> {
    let fallback = MailUi::default();
    let Some(s) = confirmation(state, &fallback) else {
        return Vec::new();
    };
    let Some(confirm) = s.mail.confirmation.as_ref() else {
        return Vec::new();
    };
    let (title, mut details, action, danger) = match confirm {
        Confirmation::Delete(intent) if intent.ids.len() == 1 => (
            t(
                "彻底删除「{0}」？",
                &[intent
                    .subjects
                    .first()
                    .filter(|subject| !subject.is_empty())
                    .cloned()
                    .unwrap_or_else(|| tr("（无主题）"))
                    .as_str()],
            ),
            tr("删除后无法恢复。"),
            "彻底删除",
            true,
        ),
        Confirmation::Delete(intent) => (
            t("彻底删除这 {0} 封邮件？", &[&intent.ids.len().to_string()]),
            tr("删除后无法恢复。"),
            "彻底删除",
            true,
        ),
        Confirmation::Logout(scope) => (
            t(
                "退出 {0}？",
                &[&scope.address.clone().unwrap_or_else(|| tr("邮箱"))],
            ),
            tr("签名、显示设置和邮件缓存一起清除。未发草稿保留在本设备上。"),
            "退出登录",
            true,
        ),
        Confirmation::DeleteMailbox(scope) => {
            let mut details = match &scope.address {
                Some(address) => t(
                    "将退出 {0}，并从侧栏移除该邮箱挂件，不会删除邮箱服务器上的邮件。",
                    &[address],
                ),
                None => tr("将从侧栏移除该邮箱挂件，不会删除邮箱服务器上的邮件。"),
            };
            if s.mail.compose().is_some_and(|draft| !draft.untouched()) {
                details = format!(
                    "{details}\n{}",
                    tr("尚未发送的内容会丢失。取消后可以继续编辑。")
                );
            }
            (
                t("删除「{0}」挂件？", &[&island_name(&s, &scope.island)]),
                details,
                "删除",
                true,
            )
        }
        Confirmation::MakeBot(scope) => (
            t(
                "给 {0} 做一个邮件助手？",
                &[&scope.address.clone().unwrap_or_else(|| tr("邮箱"))],
            ),
            tr("将创建一个连接此邮箱的专属助手，可帮你总结、检索和起草邮件。"),
            "创建",
            false,
        ),
        Confirmation::DiscardDraft(_) => (
            tr("放弃这封邮件的草稿？"),
            tr("尚未发送的内容会丢失。取消后可以继续编辑。"),
            "放弃草稿",
            true,
        ),
    };
    let cancel = s.action(|s: &mut State| s.mail.confirmation = None);
    let close = std::rc::Rc::new(dismiss_confirm);
    let mut body = col()
        .w_full()
        .child(super::confirm_dialog::consequence(k, details.clone()));
    if let (Confirmation::DeleteMailbox(_), Some(error)) = (confirm, &s.mail.error) {
        let error = genmubot_client_core::i18n::t_server(error);
        details = format!("{details}\n{error}");
        body = body.child(
            super::confirm_dialog::consequence(k, error)
                .color(crate::theme::danger(k))
                .role("alert"),
        );
    }
    let first_read = first_read(&s);
    let mut layers = super::confirm_dialog::Confirm::body(
        (&title, body, &tr(action)),
        ("mail-confirm-cancel", "mail-confirm-accept"),
        (
            danger,
            s.mail.busy && !first_read,
            first_read || !s.ready || s.mail.session.is_none(),
        ),
    )
    .layer(
        (state, k, &details),
        ("mail-confirm-shade", "mail-confirmation", "mail-confirm"),
        (view, reduced),
        cancel,
        s.action(|s: &mut State| {
            let result = s.mail.confirm();
            action_result(s, result);
        }),
        move |s: &mut State| close(s),
    );
    // Deleting the mailbox removes the trigger itself. The add key survives it.
    if let Confirmation::DeleteMailbox(scope) = confirm
        && super::popout::card_apart(state)
        && let Some(sheet) = layers.pop()
    {
        let target =
            if s.mail.question_from_header && super::island_dock::detached(state, &scope.island) {
                super::island_dock::more_anchor(&scope.island)
            } else {
                "island-add".into()
            };
        layers.push(sheet.focus_return(target));
    }
    layers
}

fn chat_target(s: &State) -> Option<ChatTarget> {
    let scope = s.attachment_scope()?;
    let used = s.selected_attachments().len() + s.pending_uploads().len();
    Some(ChatTarget {
        session: scope.session,
        bot: scope.bot,
        thread: scope.thread,
        key: scope.key,
        room: 10usize.saturating_sub(used),
    })
}

fn can_reconcile_transfer(s: &State) -> bool {
    chat_target(s).is_some_and(|target| s.mail.can_reconcile_transfer(&target))
}

fn reconcile_transfer(s: &View<'_>, k: &Kit, blocked: bool) -> El {
    let available =
        !blocked && chat_target(s).is_some_and(|target| s.mail.can_reconcile_transfer(&target));
    group(k)
        .child(note(
            tr("邮件附件上传结果待确认。请在原邮箱和聊天中重新读取附件草稿。"),
            k,
        ))
        .child(
            row()
                .gap(6.0)
                .flex_wrap()
                .child(btn(
                    s,
                    "mail-transfer-reconcile",
                    "重新读取聊天附件",
                    !available,
                    k,
                    |s| {
                        if can_reconcile_transfer(s) {
                            s.queue_reload_attachments();
                            s.mail.transfer_reconcile_requested = true;
                        }
                    },
                ))
                .child(btn(
                    s,
                    "mail-transfer-retry",
                    "重试未确认上传",
                    !available
                        || !s.mail.transfer_reconcile_requested
                        || !s.attachments_ready()
                        || s.attachment_busy(),
                    k,
                    |s| {
                        if s.attachments_ready()
                            && !s.attachment_busy()
                            && let Some(target) = chat_target(s)
                        {
                            let result = s.mail.retry_transfer(&target);
                            action_result(s, result);
                        }
                    },
                ))
                .child(btn(
                    s,
                    "mail-transfer-dismiss",
                    "结束核对",
                    blocked,
                    k,
                    |s| {
                        s.mail.transfer_retry = None;
                        s.mail.transfer_needs_retry = false;
                        s.mail.transfer_reconcile_requested = false;
                        s.mail.error = None;
                        s.mail.notice = Some(tr("已保留成功上传的附件。"));
                    },
                )),
        )
}

pub(super) fn to_chat(s: &mut State, reference: MailRef) {
    let Some(target) = chat_target(s) else {
        s.mail.error = Some(tr("请先选择聊天。"));
        return;
    };
    if !s.attachments_ready() {
        s.mail.error = Some(tr("请先恢复当前聊天的附件草稿。"));
        return;
    }
    s.mail.transfer(reference, target);
}

pub(super) fn split_quote(text: &str) -> (String, String) {
    let lines = text.lines().collect::<Vec<_>>();
    let quoted = lines.iter().position(|line| {
        let l = line.trim().to_ascii_lowercase();
        line.starts_with('>')
            || (l.starts_with("--")
                && (l.contains("original message")
                    || l.contains("原始邮件")
                    || l.contains("回复的原邮件")))
            || (l.starts_with("on ") && l.ends_with(" wrote:"))
            || l.ends_with("写道：")
            || l.ends_with("写道:")
    });
    let Some(at) = quoted else {
        return (text.to_owned(), String::new());
    };
    (lines[..at].join("\n"), lines[at..].join("\n"))
}

#[cfg(test)]
mod tests;
