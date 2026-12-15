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
        .build(k)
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
        s.mail.ui.settings_page = true;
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
    s.mail.ui.settings_page = true;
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
        if super::quota::frozen(s, id) {
            // A frozen mailbox cannot be signed in or edited; its one row leads to the upgrade.
            body = body.child(
                group(k).child(
                    row()
                        .key(format!("mail-settings-account-{id}"))
                        .w_full()
                        .min_h(36.0)
                        .padding(6.0)
                        .gap(8.0)
                        .center_y()
                        .radius(crate::theme::radius::SM)
                        .hover(crate::theme::hover_fill(k))
                        .focus_ring(1.5, -1.0, k.c.border_focus)
                        .focusable(true)
                        .role("button")
                        .label(name)
                        .on_press(super::quota::open_upgrade)
                        .child(copy(name, k).grow(1.0).min_w(0.0))
                        .child(note(tr("挂件已冰封"), k)),
                ),
            );
            continue;
        }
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
                    s.mail.ui.settings_page = true;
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
            .child(
                rune::icon(&super::icons::CHEVRON_DOWN, 14.0)
                    .color(k.c.text_muted)
                    .rotate(if expanded { std::f32::consts::PI } else { 0.0 })
                    .a11y_hidden(),
            );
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
                account.child(note(tr("正在读取"), k).role("status"))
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
        s.mail.ui.writing = true;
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
    s.mail.ui.writing = true;
    s.mail.ui.confirmation = None;
    open_card(s);
}

pub(crate) fn card(state: &State, k: &Kit) -> El {
    let fallback = MailUi::default();
    let view = View::new(state, state.mail.card.clone(), false, &fallback);
    let id = state.mail.card.clone().unwrap_or_default();
    let body = panel_body(&view, k);
    // Without a page the letter's words are drawn: those scroll with the card. A page sets its
    // own widths, so it runs the card's width (the reading layout's bleed).
    let page = html_request(state, &id).is_some();
    let body = if page {
        super::reader::bleed(body.grow(1.0).min_h(0.0))
            .grow(1.0)
            .min_h(0.0)
    } else {
        super::parts::scrollbar(
            k,
            col()
                .grow(1.0)
                .min_h(0.0)
                .scroll(rune::ScrollSpec {
                    stick_bottom: false,
                })
                .child(super::reader::column(body)),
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

/// A drop opens the exact mailbox's draft. Sending and saving stay explicit actions.
pub(super) fn drop_into_draft(s: &mut State, id: &str, attach: impl FnOnce(&mut MailState)) {
    if !s.ready
        || s.mail.session.is_none()
        || s.mail.session != s.backend_session
        || s.mail.busy
        || s.mail.busy_for(id)
        || s.mail.confirming()
        || !super::island_dock::is_shown(s, id)
        || super::quota::frozen(s, id)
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

pub(super) fn widget(state: &State, k: &Kit, id: &str) -> El {
    let fallback = MailUi::default();
    let mut view = View::new(state, Some(id.to_owned()), false, &fallback);
    view.docked = true;
    let header = super::island_dock::drag_header(state, head(&view, k, id), id);
    let island = id.to_owned();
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
        .child(panel_body(&view, k).px(12.0).pt(4.0).pb(12.0));
    let body = super::parts::scrollbar(k, body);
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
        28.0,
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
    button.build(k).key(key).grow(1.0)
}

/// TextLink, which a busy mailbox switches off.
fn text_link(
    view: &View<'_>,
    key: &str,
    label: String,
    disabled: bool,
    k: &Kit,
    action: impl Fn(&mut State) + 'static,
) -> El {
    let ink = k.c.text_accent;
    let link = super::link_capsule(k, key, &label, ink, None);
    if disabled {
        link.focusable(false)
            .disabled(true)
            .hover(ink.alpha(0.07))
            .opacity(0.45)
    } else {
        link.on_press(view.action(action))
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

fn can_delete_mailbox(s: &View<'_>) -> bool {
    s.mail
        .mailbox()
        .and_then(|b| b.status.as_ref())
        .is_some_and(|status| status.address.is_none())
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
            s.mail.confirmation = Some(Confirmation::MakeBot(scope));
        }
    }
}

fn delete_mailbox(s: &mut State) {
    if let Some(scope) = s.mail.scope() {
        s.mail.confirmation = Some(Confirmation::DeleteMailbox(scope));
    }
}

pub(super) fn desktop_menu(state: &State, id: &str) -> super::menu::Menu {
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
            .sep()
    } else if can_delete_mailbox(&s) {
        menu.item(
            "mail-delete-mailbox",
            t("删除 {0}", &[&island_name(&s, id)]),
            pick(delete_mailbox),
        )
        .disabled(blocked)
        .danger()
        .sep()
    } else {
        menu
    }
}

fn head(s: &View<'_>, k: &Kit, id: &str) -> El {
    let blocked = s.mail.busy || !s.ready || s.mail.session.is_none();
    let desktop = super::island_dock::detached(s, id);
    let name = island_name(s, id);
    let name = name.as_str();
    if !s.docked {
        let bar = super::reader::bar("mail-widget-header")
            .label(name.to_owned())
            .child(super::reader::title(
                s,
                k,
                "mail-card-title",
                name.to_owned(),
            ))
            .child(tool(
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
    let mut head = row()
        .key("mail-widget-header")
        .label(name.to_owned())
        .w_full()
        .min_h(36.0)
        .pt(6.0)
        .pb(4.0)
        .pl(12.0)
        .pr(6.0)
        .gap(2.0)
        .center_y();
    head = head.child(
        text(name.to_owned())
            .role("heading")
            .font(crate::theme::title_font(s, k))
            .color(k.c.text_base)
            .max_lines(1)
            .grow(1.0)
            .min_w(0.0),
    );
    if signed_in(s) {
        if !desktop {
            head = head.child(tool(
                s,
                "mail-assistant",
                "邮件助手",
                &super::panels::icons::BOT,
                blocked,
                k,
                assistant,
            ));
            head = head.child(tool(
                s,
                "mail-refresh",
                "刷新",
                &super::icons::REFRESH,
                blocked,
                k,
                |s| s.mail.refresh(),
            ));
        }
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
    } else if !desktop && can_delete_mailbox(s) {
        head = head.child(super::icon_key::icon_key(
            "mail-delete-mailbox",
            t("删除 {0}", &[name]),
            &super::icons::TRASH_2,
            28.0,
            k,
            super::icon_key::Look::default().disabled(blocked),
            s.action(delete_mailbox),
        ));
    }
    if desktop {
        return head.children(super::island_dock::desktop_keys(
            k,
            id,
            "mail-minimize",
            28.0,
        ));
    }
    let minimize = id.to_owned();
    head.child(tool(
        s,
        "mail-minimize",
        "最小化",
        &super::icons::MINIMIZE2,
        s.mail.busy,
        k,
        move |s| {
            s.mail.hide();
            super::island_dock::minimize(s, &minimize);
        },
    ))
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
        return body.child(super::parts::spinner(k, 16.0).key("mail-loading"));
    };
    if status.address.is_none() || b.relogin {
        body = body.child(sign_in(s, k));
        if b.relogin && s.mail.microsoft.is_none() {
            body = body.child(row().child(text_link(
                s,
                "mail-relogin-cancel",
                tr("取消"),
                s.mail.busy,
                k,
                cancel_relogin,
            )));
        }
        return body;
    }
    let writing = s.mail.writing && s.mail.compose().is_some() && !s.docked;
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
        body.child(compose(s, k))
    } else if b.letter.is_some() {
        body.child(letter(s, k))
    } else if s.mail.busy {
        body.child(super::parts::spinner(k, 16.0).key("mail-loading"))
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

/// `.mail-foot`: the letter's or the draft's actions, under a hairline, outside the scroll.
fn foot(s: &View<'_>, k: &Kit) -> Option<El> {
    let b = s.mail.mailbox()?;
    if !signed_in(s) {
        return None;
    }
    let tools = if s.mail.writing && s.mail.compose().is_some() {
        compose_tools(s, k)
    } else if b.letter.is_some() {
        letter_tools(s, k)
    } else {
        return None;
    };
    Some(
        col()
            .w_full()
            .child(crate::theme::hairline(k))
            .child(tools.w_full().pt(8.0).px(12.0).pb(12.0)),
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
                .child(super::panels::quiet_action(
                    k,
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
            |s| {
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
            move |s| s.dispatch(Action::OpenUrl(help.clone())),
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

fn compose(s: &View<'_>, k: &Kit) -> El {
    let d = s.mail.compose().unwrap();
    let id = s.mail.current.clone().unwrap();
    let blocked = s.mail.busy || !s.ready || s.mail.session.is_none();
    let mut body = col().w_full().gap(8.0).key(format!("mail-compose-{id}"));
    let account = s
        .mail
        .mailbox()
        .and_then(|b| b.status.as_ref())
        .and_then(|st| st.address.as_deref())
        .unwrap_or("");
    if d.account.as_deref() != Some(account) {
        let account = account.to_string();
        body = body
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
            ));
    }
    body = body.child(super::field::field(
        k,
        tr("收件人"),
        false,
        draft_input(s, k, &id, "to", "收件人", blocked),
    ));
    if d.show_cc {
        body = body.child(super::field::field(
            k,
            tr("抄送"),
            false,
            draft_input(s, k, &id, "cc", "抄送", blocked),
        ));
    } else {
        body = body.child(row().child(text_link(
            s,
            "mail-show-cc",
            tr("添加抄送"),
            blocked,
            k,
            |s| {
                if let Some(d) = s.mail.compose_mut() {
                    d.show_cc = true;
                }
            },
        )));
    }
    body = body.child(super::field::field(
        k,
        tr("邮件主题"),
        false,
        draft_input(s, k, &id, "subject", "邮件主题", blocked),
    ));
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
        format_bar(s, k, &d.text, blocked)
    } else {
        row().center_y()
    };
    body = body.child(tools.w_full().child(el().grow(1.0)).child(clip));
    // Under the paperclip that adds them: below the body a short window hides them.
    if !d.files.is_empty() {
        let rows = d
            .files
            .iter()
            .enumerate()
            .map(|(index, file)| {
                list_line_static(
                    32.0,
                    Some(file_mark(&file.name, k)),
                    row_title(file.name.clone(), k, false),
                    Some(row_subtitle(size_label(file.size), k, false)),
                )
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
        body = body.child(super::divided(k, rows).key("mail-draft-files"));
    }
    if keep_formatting {
        body = body.child(
            note(tr(RICH_DRAFT_REQUIRES_UPDATE), k)
                .role("status")
                .key("mail-draft-format-unavailable"),
        );
    }
    body = body.child(
        crate::view::parts::Textarea::new(&d.text)
            .label(tr("正文"))
            .placeholder(tr("正文"))
            .rows(16)
            .disabled(blocked || keep_formatting)
            .on_edit(s.edit(move |s: &mut State| {
                if let Some(d) = s.mail.drafts.get_mut(&edit_id) {
                    &mut d.text
                } else {
                    &mut s.mail.ui.scratch
                }
            }))
            .on_change(s.tx(move |s: &mut State, _| {
                if let Some(d) = s.mail.drafts.get_mut(&change_id) {
                    d.changed();
                }
            }))
            .build(k)
            .min_h(240.0)
            .key(format!("mail-draft-text-{id}")),
    );
    if let Some(signature) = s
        .mail
        .mailbox()
        .and_then(|b| b.status.as_ref())
        .map(|st| &st.signature)
        .filter(|st| !st.is_empty())
    {
        body = body
            .child(note(format!("-- \n{signature}"), k).font(crate::theme::font(k, 12.0, 400.0)));
    }
    if d.uncertain {
        body = body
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
            super::icon_key::icon_key(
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
        };
    let mut bar = row().key("mail-format").gap(4.0).center_y();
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
    bar = bar.child(el().w(8.0));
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
    key: &'static str,
    rest: Option<&'static str>,
    tools: Vec<FootTool>,
) -> El {
    let open = s
        .mail
        .foot_hover
        .filter(|key| tools.iter().any(|t| t.key == *key && !t.disabled))
        .or(rest);
    // Five keys leave the open one little room: closer together, it holds its words.
    let gap = if tools.len() > 3 { 4.0 } else { 8.0 };
    // The keys sit at the card's right edge; the open one is a third of the row at most.
    // Clear `foot_hover` only when the pointer leaves the row so crossing the gap between
    // adjacent keys never snaps the default key back open and oscillates under the pointer.
    let mut row = row()
        .key(key)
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
        let open = open == Some(key);
        // One button open or closed: the glyph slides and the words fade inside it, rather
        // than a glyph key and a primary cross-fading their two glyphs over each other.
        let motion = rune::Spring::from_motion(0.42, 0.0);
        let words = tr(words);
        let button = crate::theme::Button::new(tr(aloud))
            .variant(if open {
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
            .build(k)
            .key(key)
            .motion(motion)
            .clip_rounded(crate::theme::radius::PILL);
        let button = if open {
            button.grow(1.0).max_w(190.0)
        } else {
            button.px(0.0).w(32.0)
        };
        let button = if let Some(tip) = help {
            button.help(tip)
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
    let mut tools: Vec<FootTool> = vec![FootTool {
        key: "mail-compose-send",
        labels: ["发送"; 2],
        glyph: &super::icons::SEND,
        disabled: blocked || d.to.text.trim().is_empty() || unsure || keep_formatting,
        help: None,
        action: Box::new(|s| {
            let result = s.mail.submit(false);
            action_result(s, result);
        }),
    }];
    if s.mail
        .mailbox()
        .is_some_and(|b| !b.pop() && b.named("drafts").is_some())
    {
        tools.push(FootTool {
            key: "mail-compose-save",
            labels: ["存草稿"; 2],
            glyph: &super::panels::icons::FILE_TEXT,
            disabled: blocked || unsure || keep_formatting,
            help: None,
            action: Box::new(|s| {
                let result = s.mail.submit(true);
                action_result(s, result);
            }),
        });
    }
    tools.push(FootTool {
        key: "mail-compose-discard",
        labels: ["放弃草稿"; 2],
        glyph: &super::icons::TRASH_2,
        disabled: blocked,
        help: None,
        action: Box::new(|s| {
            if let Some(id) = s.mail.current.clone() {
                s.mail.confirmation = Some(Confirmation::DiscardDraft(id));
            }
        }),
    });
    foot_row(
        s,
        k,
        "mail-compose-footer",
        Some("mail-compose-send"),
        tools,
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
    let mut input = TextInput::new(edit)
        .label(tr(label))
        .width(None)
        .disabled(blocked);
    if field != "subject" {
        input = input.placeholder(tr("多个地址用逗号隔开…"));
    }
    crate::theme::well(
        k,
        input
            .on_edit(s.edit(move |s: &mut State| {
                if let Some(d) = s.mail.drafts.get_mut(&edit_id) {
                    match field {
                        "to" => &mut d.to,
                        "cc" => &mut d.cc,
                        _ => &mut d.subject,
                    }
                } else {
                    &mut s.mail.ui.scratch
                }
            }))
            .on_change(s.tx(move |s: &mut State, _| {
                if let Some(d) = s.mail.drafts.get_mut(&change_id) {
                    d.changed();
                }
            }))
            .plain()
            .build(k),
        (edit).focused,
    )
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
            s.mail.ui.settings_page = false;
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
    super::tabs::compact(k, &key, &name, glyph, selected, disabled, view.action(pick))
}

fn list(s: &View<'_>, k: &Kit) -> El {
    let b = s.mail.mailbox().unwrap();
    let blocked = s.mail.busy || !s.ready || s.mail.session.is_none();
    let mut body = col().key("mail-folder-body").w_full().gap(12.0);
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
        body = body.child(line);
    }
    let search_island = s.mail.current.clone().unwrap_or_default();
    let search_edit_id = search_island.clone();
    let search_key_id = search_island.clone();
    let has_search = !b.search.text.is_empty() || !b.query.is_empty();
    let mut search_bar = row().w_full().gap(4.0).center_y().child(
        crate::theme::search(
            k,
            TextInput::new(&b.search)
                .label(tr("搜索邮件"))
                .placeholder(tr("搜索邮件"))
                .disabled(blocked)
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
                    s.mail.ui.settings_page = false;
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
                }),
            b.search.focused,
        )
        .key("mail-search")
        .grow(1.0)
        .min_w(0.0),
    );
    if has_search {
        search_bar = search_bar.child(tool(
            s,
            "mail-search-clear",
            "清空搜索",
            &super::icons::X,
            blocked,
            k,
            |s| {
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
            },
        ));
    }
    body = body.child(search_bar);
    let starred_only = b.filter == Filter::Starred;
    let visible_count = b.page().map_or(0, |page| {
        page.list
            .iter()
            .filter(|item| !starred_only || item.flagged == Some(true))
            .count()
    });
    let empty = visible_count == 0;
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
                .child(super::panels::quiet_action(
                    k,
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
                        .build(k)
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
            let pane_w = if super::island_dock::narrow(s) {
                super::island_dock::window_width(s)
            } else if !s.docked {
                super::island_dock::window_width(s).min(720.0)
            } else {
                let box_ = super::island_dock::geometry(s);
                let primary = box_.right - box_.left;
                let in_second = s.mail.current.as_deref().is_some_and(|id| {
                    s.island_dock
                        .layout
                        .columns
                        .get(1)
                        .is_some_and(|column| column.iter().any(|item| item == id))
                });
                if in_second {
                    let secondary =
                        (super::island_dock::width(s) - primary - super::island_dock::PANEL_GAP)
                            .max(0.0);
                    if secondary > 0.0 { secondary } else { primary }
                } else {
                    primary
                }
            };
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
        body = body.child(tools);
    }
    let Some(page) = b.page() else {
        if s.mail.error.is_some() {
            return body;
        }
        return body.child(
            super::parts::spinner(k, 16.0)
                .key("mail-loading")
                .role("status")
                .label(tr("正在读取邮件"))
                .instant_changes(),
        );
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
        super::divided(
            k,
            page.list
                .iter()
                .filter(|item| !starred_only || item.flagged == Some(true))
                .map(|item| mail_row(s, k, item))
                .collect(),
        )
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
            let retry = s.action(move |s| s.mail.load_list(skip));
            return body.child(rows.child(row().child(text_link(
                s,
                "mail-older-retry",
                tr("重试"),
                s.mail.busy,
                k,
                retry,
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
        s.mail.ui.settings_page = false;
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
        rune::icon(&super::icons::STAR_EDGE, 14.0).color(k.c.text_muted.alpha(0.55))
    };
    let button = el()
        .key(key)
        .size(24.0, 24.0)
        .center()
        .radius(crate::theme::radius::SM)
        .hover(crate::theme::hover_fill(k))
        .role("button")
        .label(tip.clone())
        .help(tip)
        .focusable(!blocked)
        .focus_halo(k, crate::theme::radius::SM)
        .child(glyph.a11y_hidden());
    if blocked {
        button.disabled(true).opacity(0.45)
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
            .join(" · ");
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
    let label = format!("{who} · {subject}");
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
            let point = super::chat_drop::pointer(s, drag);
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
                        if !tx
                            .window_key()
                            .is_some_and(|key| key.starts_with("widget-"))
                        {
                            super::chat_drop::track(s, point, drag, |s| {
                                Some(super::chat_drop::Item::Letter(
                                    reference.clone(),
                                    s.mail.scope()?,
                                ))
                            });
                        }
                        s.mail.drag_chip = Some((point, chip_subject.clone()));
                        tx.instant();
                    } else {
                        tx.live_only();
                    }
                }
                Phase::Up => {
                    s.mail.dragging = None;
                    s.mail.drag_chip = None;
                    if drag.data < 1.0 {
                        return;
                    }
                    let cancelled = drag.cancelled()
                        || tx
                            .window_key()
                            .is_some_and(|key| key.starts_with("widget-"));
                    super::chat_drop::finish(s, (!cancelled).then_some(point), tx);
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
            .fill(crate::theme::face_fill(k))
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

fn letter_tools(s: &View<'_>, k: &Kit) -> El {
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
        "mail-letter-footer",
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

#[derive(Default)]
struct LetterTextCache {
    entries: std::collections::HashMap<LetterCacheKey, std::sync::Arc<CachedLetterBody>>,
    order: std::collections::VecDeque<LetterCacheKey>,
}

impl LetterTextCache {
    fn get_or_parse(
        &mut self,
        letter_id: &str,
        show_quote: bool,
        shown: &str,
    ) -> std::sync::Arc<CachedLetterBody> {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        shown.hash(&mut h);
        let key = (letter_id.to_owned(), show_quote, h.finish(), shown.len());
        if let Some(cached) = self.entries.get(&key)
            && cached.body.as_ref() == shown
        {
            return std::sync::Arc::clone(cached);
        }
        let (plain_raw, quoted_raw) = split_quote(shown);
        let has_quote = !quoted_raw.is_empty();
        let parsed = std::sync::Arc::new(CachedLetterBody {
            body: std::sync::Arc::from(shown),
            plain: parse_letter_text(&plain_raw),
            has_quote,
            quoted: (show_quote && has_quote).then(|| parse_letter_text(&quoted_raw)),
        });
        let existed = self
            .entries
            .insert(key.clone(), std::sync::Arc::clone(&parsed))
            .is_some();
        if !existed {
            self.order.push_back(key);
        }
        while self.entries.len() > LETTER_CACHE_CAP {
            let Some(evict) = self.order.pop_front() else {
                break;
            };
            self.entries.remove(&evict);
        }
        parsed
    }
}

thread_local! {
    static LETTER_TEXT_CACHE: std::cell::RefCell<LetterTextCache> =
        std::cell::RefCell::new(LetterTextCache::default());
}

pub(super) fn clear_cache() {
    LETTER_TEXT_CACHE.with(|cache| *cache.borrow_mut() = LetterTextCache::default());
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

/// Who sent it and to whom, always shown under the subject: the card has room.
fn people(l: &Letter, k: &Kit) -> El {
    let fact = |label: &str, value: String| {
        row()
            .w_full()
            .gap(12.0)
            .child(
                text(tr(label))
                    .font(crate::theme::font(k, 12.0, 400.0))
                    .color(k.c.text_muted)
                    .w(44.0),
            )
            .child(
                text(value)
                    .font(crate::theme::font(k, 12.0, 400.0))
                    .color(k.c.text_base)
                    .wrap_anywhere()
                    .grow(1.0),
            )
    };
    let mut facts = col()
        .w_full()
        .gap(4.0)
        .key("mail-people")
        .child(fact("发件人", l.from.clone().unwrap_or_default()))
        .child(fact("收件人", l.to.join(", ")));
    if !l.cc.is_empty() {
        facts = facts.child(fact("抄送", l.cc.join(", ")));
    }
    facts
}

fn letter_heading(l: &Letter, language: &str, star: Option<El>, k: &Kit) -> El {
    let subject = l
        .subject
        .clone()
        .filter(|subject| !subject.is_empty())
        .unwrap_or_else(|| tr("（无主题）"));
    col()
        .w_full()
        .gap(12.0)
        .key(format!("mail-letter-{}", l.id))
        .child(
            list_line_static(
                32.0,
                None,
                text(subject)
                    .font(crate::theme::font(k, 15.0, 600.0))
                    .color(k.c.text_base)
                    .wrap_anywhere(),
                None,
            )
            .child(small(when(l.date.as_deref(), language, true), k))
            .children(star)
            .key("mail-head"),
        )
        .child(people(l, k))
}

fn letter_text(
    l: &Letter,
    shown: &str,
    expanded: bool,
    toggle: impl Fn(&mut State) + 'static,
    k: &Kit,
) -> El {
    let parsed =
        LETTER_TEXT_CACHE.with(|cache| cache.borrow_mut().get_or_parse(&l.id, expanded, shown));
    let mut letter = col()
        .key("mail-letter")
        .w_full()
        .gap(8.0)
        .child(render_parsed_letter_text(&parsed.plain, k, k.c.text_base));
    if parsed.has_quote {
        letter = letter.child(
            super::quiet_disclosure(k, "mail-toggle-quote", tr("引用的原文"), expanded)
                .on_press(toggle),
        );
        if let Some(quoted) = &parsed.quoted {
            letter = letter.child(render_parsed_letter_text(quoted, k, k.c.text_muted));
        }
    }
    letter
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
    let mut body = letter_heading(l, language, None, k).child(letter_text(
        l,
        &l.text,
        expanded,
        |s| {
            if let Some(p) = &mut s.source_preview {
                p.toggle_quote();
            }
        },
        k,
    ));
    if l.truncated {
        body = body.child(note(tr("邮件正文过长，当前只显示部分内容。"), k));
    }
    if !l.attachments.is_empty() {
        body = body.child(super::divided(
            k,
            l.attachments.iter().map(|p| part_row(p, k)).collect(),
        ));
    }
    body
}

fn letter(s: &View<'_>, k: &Kit) -> El {
    let b = s.mail.mailbox().unwrap();
    let l = b.letter.as_ref().unwrap();
    let blocked = s.mail.busy || !s.ready || s.mail.session.is_none();
    let mut truncated = l.truncated;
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
    let mut body = letter_heading(l, &s.language, star, k);
    let inline_html = l.html && PAGES;
    if inline_html {
        body = body.grow(1.0).min_h(0.0).child(super::content::mail(
            s,
            k,
            s.mail.current.as_deref().unwrap(),
        ));
    } else {
        let shown;
        (shown, truncated) = l.shown_text(!PAGES);
        body = body.child(letter_text(
            l,
            shown,
            b.show_quote,
            s.action(|s: &mut State| {
                if let Some(b) = s.mail.mailbox_mut() {
                    b.show_quote = !b.show_quote;
                }
            }),
            k,
        ));
    }
    if truncated {
        body = body.child(note(tr("邮件正文过长，当前只显示部分内容。"), k));
    }
    if !l.attachments.is_empty() {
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
                            if let Some(scope) =
                                s.mail.scope().filter(|scope| scope.address.is_some())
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
        body = body.child(super::divided(k, rows));
    }
    body.children(s.hooks.decorators().mail_client_letter_strip(s, k))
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
        .bots
        .iter()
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

fn confirmation<'a>(state: &'a State, fallback: &'a MailUi) -> Option<View<'a>> {
    let id = if state.mail.ui.confirmation.is_some() {
        state.mail.current.clone()
    } else {
        state
            .mail
            .inactive_ui
            .iter()
            .find(|(_, ui)| ui.confirmation.is_some())
            .map(|(id, _)| id.clone())
    }?;
    let settings = state.mail.ui_for(&id)?.settings_page;
    Some(View::new(state, Some(id), settings, fallback))
}

pub(super) fn dismiss_confirm(state: &mut State) {
    if let Some(view) = confirmation(state, &MailUi::default())
        && !view.mail.busy
    {
        view.action(|s| s.mail.confirmation = None)(state);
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
    let (title, details, action, danger) = match confirm {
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
        Confirmation::DeleteMailbox(scope) => (
            t("删除「{0}」挂件？", &[&island_name(&s, &scope.island)]),
            tr("将从侧栏移除该邮箱挂件，不会删除邮箱服务器上的邮件。"),
            "删除",
            true,
        ),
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
    let body = if details.is_empty() {
        el()
    } else {
        super::confirm_dialog::consequence(k, details.clone())
    };
    let cancel = s.action(|s: &mut State| s.mail.confirmation = None);
    let close = std::rc::Rc::new(dismiss_confirm);
    let dialog = super::confirm_dialog::Confirm {
        title: &title,
        body,
        confirm: &tr(action),
        danger,
        busy: s.mail.busy,
        blocked: !s.ready || s.mail.session.is_none(),
        cancel_key: "mail-confirm-cancel",
        confirm_key: "mail-confirm-accept",
    }
    .build(
        &s,
        k,
        cancel,
        s.action(|s: &mut State| {
            let result = s.mail.confirm();
            action_result(s, result);
        }),
    );
    if super::popout::in_prompt(state) {
        return vec![
            dialog
                .key("mail-confirmation")
                .role("alertdialog")
                .label(title)
                .window_drag(),
        ];
    }
    let radius = crate::theme::glass_radius(&s);
    let w = 400.0_f32.min(view[0] - 32.0);
    let h = super::confirm_dialog::height(&s, k, &title, &details, w).min(view[1] - 32.0);
    // ConfirmDialog is Dialog sm, as the window draws every dialog: a blurred scrim, then the
    // solid sheet risen into place. 13 is the sheet a dialog over another dialog uses.
    let (left, top) = ((view[0] - w) * 0.5, (view[1] - h) * 0.5);
    let shade = crate::theme::shade(
        el().key("mail-confirm-shade")
            .absolute(0.0, 0.0)
            .size(view[0], view[1]),
        &s,
        k,
    )
    .a11y_hidden()
    .transition(super::motion::overlay_transition(
        rune::Transition::opacity(),
        false,
        reduced,
    ));
    let sheet = crate::theme::surface(super::clip_inside(dialog, [radius; 4]), &s, k, 13)
        .corners([radius; 4])
        .key("mail-confirmation")
        .role("alertdialog")
        .label(title)
        .absolute(left, top)
        .size(w, h)
        .transition(super::motion::anchored_overlay(
            &s,
            "mail-confirm",
            [left, top, w, h],
            reduced,
            [0.0, 0.0],
        ))
        .modal(true, move |s: &mut State| close(s));
    vec![shade, crate::theme::page_probe(&s), sheet]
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
mod tests {
    use super::*;
    use rune::{Cx, Env, Runtime};
    fn fixture() -> State {
        let mut s = State {
            ready: true,
            fixture: true,
            backend_session: Some(7),
            selected: Some("chatbot".into()),
            islands: vec![json!({"id":"mail-1","kind":"mail","name":"owner@example.invalid"})],
            bots: vec![json!({"id":"chatbot","name":"小助手"})],
            ..State::default()
        };
        s.mail.session = Some(7);
        s.mail.current = Some("mail-1".into());
        let b = Mailbox {
            status: Some(MailStatus {
                address: Some("owner@example.invalid".into()),
                protocol: "imap".into(),
                rich_text: true,
                attachments: true,
                ..Default::default()
            }),
            folders: vec![
                Folder {
                    name: "INBOX".into(),
                    label: "收件箱".into(),
                    role: Some("inbox".into()),
                },
                Folder {
                    name: "Trash".into(),
                    label: "垃圾箱".into(),
                    role: Some("trash".into()),
                },
            ],
            letter: Some(Letter {
                id: "1".into(),
                reply_to: "sender@example.invalid".into(),
                from: Some("sender@example.invalid".into()),
                subject: Some("合成邮件".into()),
                text: "你好。".into(),
                ..Default::default()
            }),
            ..Mailbox::default()
        };
        s.mail.boxes.insert("mail-1".into(), b);
        open_card(&mut s);
        s
    }
    #[test]
    fn a_phone_reads_the_laid_out_letter_instead_of_its_plain_part() {
        let letter = Letter {
            text: "092054R29u2804405F".into(),
            html_text: Some("ドメイン名有効期限".into()),
            ..Default::default()
        };
        assert_eq!(letter.shown_text(true), ("ドメイン名有効期限", false));
        assert_eq!(letter.shown_text(false), ("092054R29u2804405F", false));
        let plain = Letter {
            text: "你好。".into(),
            html_text: Some(" ".into()),
            ..Default::default()
        };
        assert_eq!(plain.shown_text(true), ("你好。", false));
        let long = Letter {
            text: "hi".into(),
            html_text: Some("…".into()),
            html_truncated: true,
            ..Default::default()
        };
        assert_eq!(long.shown_text(true), ("…", true));
    }

    fn view(s: &State, _: &mut Cx<State>) -> El {
        let k = Kit::neutral(false);
        let main = if s.mail.ui.settings_page {
            settings_panel(s, &k)
        } else {
            // The widget's list, and the card a letter or a draft opens in beside it.
            let id = s.mail.current.clone().unwrap_or_default();
            row().child(widget(s, &k, &id).w(560.0).h(2000.0)).children(
                (s.panel.as_deref() == Some(CARD)).then(|| card(s, &k).w(600.0).h(2000.0)),
            )
        };
        let menu = (s.panel.as_deref() == Some(FOLDERS_MENU))
            .then(|| folders_menu(s, &k))
            .flatten()
            .map(|menu| menu.build(&k).w(260.0).absolute(800.0, 300.0));
        el().size(1200.0, 2000.0)
            .child(main)
            .children(menu)
            .children(confirm_layer(s, &k, [1200.0, 2000.0], true))
    }
    fn runtime(s: State) -> Runtime<State> {
        let mut rt = Runtime::new(s, view, (1200.0, 2000.0), Env::new(false, 1.0));
        for _ in 0..4 {
            rt.frame(0.0);
        }
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    fn click(rt: &mut Runtime<State>, key: &str) {
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }
    #[test]
    fn a_letter_opens_in_a_card_and_the_widget_keeps_the_list() {
        let mut s = fixture();
        s.panel = None;
        let mut rt = runtime(s);
        // Closed, the widget shows no letter of its own.
        assert!(rt.find("mail-letter-reply").is_none());
        open_card(&mut rt.state);
        click(&mut rt, "mail-letter-reply");
        assert!(rt.find("mail-compose-send").is_some());
        click(&mut rt, "mail-card-close");
        assert!(rt.state.panel.is_none());
        assert!(rt.state.mail.mailbox().unwrap().letter.is_none());
        // Nothing left to show, the card is done; a letter on its way keeps it.
        assert!(card_done(&rt.state));
        rt.state.mail.read("2".into());
        open_card(&mut rt.state);
        assert!(!card_done(&rt.state));
    }
    #[test]
    fn another_pane_taking_the_mailbox_leaves_the_card_with_its_own() {
        let mut s = fixture();
        s.islands
            .push(json!({"id":"mail-2","kind":"mail","name":"Second"}));
        s.mail.boxes.insert("mail-2".into(), Mailbox::default());
        let mut rt = runtime(s);
        // A list paging behind the card makes the other mailbox current.
        rt.state.mail.activate(Some("mail-2".into()));
        rt.settle_all();
        rt.frame(0.0);
        assert!(!card_done(&rt.state));
        assert!(rt.find("mail-letter-reply").is_some());
        // The card's own key works on its own mailbox.
        click(&mut rt, "mail-letter-reply");
        assert_eq!(rt.state.mail.current.as_deref(), Some("mail-1"));
        assert!(rt.state.mail.drafts.contains_key("mail-1"));
        rt.state.mail.activate(Some("mail-2".into()));
        click(&mut rt, "mail-card-close");
        assert!(rt.state.mail.boxes["mail-1"].letter.is_none());
        assert!(!rt.state.mail.ui_for("mail-1").unwrap().writing);
    }
    #[test]
    fn mail_filters_animate_smoothly_without_instant_changes_suppression() {
        let mut s = fixture();
        s.panel = None;
        let mut rt = runtime(s);
        let (x, y) = rt
            .find("mail-filter-Unread")
            .expect("mail filter tab rendered");
        rt.pointer_move(x, y);
        rt.frame(0.0);
        rt.frame(0.08);
        for key in [
            "mail-filter-All",
            "mail-filter-Unread",
            "mail-filter-Unread-glyph",
            "mail-filter-Unread-words",
        ] {
            assert!(
                rt.presented_pose(key).unwrap().moving(),
                "{key} must spring smoothly on hover rather than being suppressed by instant_changes"
            );
        }
    }
    #[test]
    fn the_bar_formats_the_draft_and_it_leaves_as_html() {
        let mut rt = runtime(fixture());
        click(&mut rt, "mail-letter-reply");
        let d = rt.state.mail.compose_mut().unwrap();
        d.text.text = "hello world".into();
        d.text.set_selection(0, 5);
        click(&mut rt, "mail-format-bold");
        click(&mut rt, "mail-format-bullets");
        let data = rt.state.mail.compose().unwrap().data();
        let html = data.html.clone().unwrap();
        assert!(
            html.contains("<b>hello</b>") || html.contains("<strong>hello</strong>"),
            "{html}"
        );
        assert!(html.contains("<ul>"), "{html}");
        assert_eq!(data.text, "hello world");
        // Saved and restored, the formatting comes back; plain words carry no html.
        assert_eq!(Compose::new(data.clone()).data(), data);
        let plain = DraftData {
            text: "hi".into(),
            ..Default::default()
        };
        assert!(Compose::new(plain).data().html.is_none());
    }

    #[test]
    fn old_server_shows_a_plain_editor_and_keeps_formatted_local_draft() {
        let mut s = fixture();
        let b = s.mail.mailbox_mut().unwrap();
        b.status.as_mut().unwrap().rich_text = false;
        b.folders.push(Folder {
            name: "Drafts".into(),
            label: "草稿".into(),
            role: Some("drafts".into()),
        });
        let mut rt = runtime(s);
        click(&mut rt, "mail-letter-reply");
        assert!(rt.find("mail-format").is_none());
        assert!(!rt.state.mail.compose().unwrap().text.is_rich());

        rt.update(|s, _| {
            let mut data = s.mail.compose().unwrap().data();
            data.text = "hello".into();
            data.html = Some("<p><b>hello</b></p>".into());
            s.mail.drafts.insert("mail-1".into(), Compose::new(data));
        });
        let before = rt.state.mail.compose().unwrap().data();
        rt.frame(0.0);
        assert!(rt.find("mail-draft-format-unavailable").is_some());
        click(&mut rt, "mail-compose-send");
        click(&mut rt, "mail-compose-save");
        assert!(rt.state.mail.actions.is_empty());
        assert_eq!(rt.state.mail.compose().unwrap().data(), before);
        click(&mut rt, "mail-card-close");
        assert_eq!(rt.state.mail.compose().unwrap().data(), before);
    }
    #[test]
    fn a_bots_letter_opens_as_the_owners_draft() {
        let mut s = fixture();
        s.panel = None;
        let request = json!({"method": "POST", "path": "/mail-1/send", "query": {"folder": "Work"},
            "body": {"to": "z@example.invalid", "subject": "Re: 周报", "text": "收到", "reply_to": "7"}});
        let (island, draft) = prepare_take_letter(&mut s, &request).unwrap();
        assert!(s.panel.is_none());
        take_rejected_letter(&mut s, island, draft);
        assert_eq!(s.panel.as_deref(), Some(CARD));
        assert!(s.mail.writing);
        let d = s.mail.compose().unwrap().data();
        assert_eq!(
            (d.to.as_str(), d.text.as_str(), d.folder.as_str()),
            ("z@example.invalid", "收到", "Work")
        );
        assert_eq!(d.reply_to.as_deref(), Some("7"));
        assert_eq!(d.account.as_deref(), Some("owner@example.invalid"));
        let listed = json!({"method": "POST", "path": "/mail-1/send",
            "body": {"to": ["a@example.invalid", "b@example.invalid"], "cc": ["c@example.invalid"], "text": "x"}});
        let mut l = fixture();
        let (island, draft) = prepare_take_letter(&mut l, &listed).unwrap();
        take_rejected_letter(&mut l, island, draft);
        let d = l.mail.compose().unwrap().data();
        assert_eq!(
            (d.to.as_str(), d.cc.as_str()),
            ("a@example.invalid, b@example.invalid", "c@example.invalid")
        );
        // The owner's own writing is never overwritten.
        s.mail.compose_mut().unwrap().text.text = "我自己写的".into();
        assert!(prepare_take_letter(&mut s, &request).is_none());
        assert_eq!(s.mail.compose().unwrap().text.text, "我自己写的");
        assert!(s.mail.error.is_some());
        // A mailbox still being read binds no draft, and the Bot's request keeps waiting.
        let mut s = fixture();
        s.mail.drafts.clear();
        s.mail.boxes.get_mut("mail-1").unwrap().status = None;
        assert!(prepare_take_letter(&mut s, &request).is_none());
        assert!(s.mail.drafts.is_empty());
    }
    #[test]
    fn a_bots_rejected_letter_cannot_replace_new_writing_or_open_for_a_changed_account() {
        let request = json!({"method":"POST","path":"/mail-1/send","body":{"text":"Bot 写的"}});
        let mut s = fixture();
        s.panel = None;
        let (island, draft) = prepare_take_letter(&mut s, &request).unwrap();
        let owner_draft = DraftData {
            text: "我自己写的".into(),
            account: draft.account.clone(),
            ..Default::default()
        };
        s.mail
            .drafts
            .insert(island.clone(), Compose::new(owner_draft.clone()));
        take_rejected_letter(&mut s, island.clone(), draft.clone());
        assert_eq!(s.mail.drafts[&island].data(), owner_draft);
        assert!(s.mail.error.is_some());

        s.panel = None;
        let mailbox = s.mail.boxes.get_mut(&island).unwrap();
        mailbox.status.as_mut().unwrap().address = Some("new@example.invalid".into());
        take_rejected_letter(&mut s, island.clone(), draft);
        assert!(s.panel.is_none());
        assert_eq!(s.mail.drafts[&island].data(), owner_draft);
        assert!(s.error.is_some());
    }
    #[test]
    fn reply_click_cannot_turn_into_send_on_the_same_pointer_release() {
        let mut rt = runtime(fixture());
        click(&mut rt, "mail-letter-reply");
        assert!(rt.state.mail.writing);
        assert!(rt.state.mail.actions.is_empty());
        assert!(rt.find("mail-compose-send").is_some());
        click(&mut rt, "mail-compose-send");
        assert!(matches!(
            rt.state.mail.actions.front(),
            Some(MailAction::Send { .. })
        ));
    }
    /// The words drawn inside the element with this key.
    fn words(rt: &Runtime<State>, key: &str) -> Vec<String> {
        rt.elements()
            .into_iter()
            .filter(|e| e.path.contains(&format!("{key}/")))
            // A closed key keeps its words folded away and clear.
            .filter(|e| e.opacity > 0.0 && e.rect[2] > 0.0)
            .filter_map(|e| e.text)
            .collect()
    }
    /// Puts the pointer on the key and lets the foot settle.
    fn point(rt: &mut Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap();
        rt.pointer_move(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }
    #[test]
    fn the_letters_key_under_the_pointer_says_what_it_does() {
        let mut s = fixture();
        let b = s.mail.mailbox_mut().unwrap();
        for (name, role) in [("Archive", "archive"), ("Junk", "junk")] {
            b.folders.push(Folder {
                name: name.into(),
                label: name.into(),
                role: Some(role.into()),
            });
        }
        let mut rt = runtime(s);
        let tools = [
            ("mail-archive", "归档"),
            ("mail-junk", "垃圾邮件"),
            ("mail-delete", "删除"),
            ("mail-to-chat", "带到聊天"),
        ];
        assert_eq!(words(&rt, "mail-letter-reply"), ["回复"]);
        for (key, word) in tools {
            assert!(words(&rt, key).is_empty(), "{key}");
            point(&mut rt, key);
            assert_eq!(words(&rt, key), [word], "{key}");
            assert!(words(&rt, "mail-letter-reply").is_empty(), "{key}");
        }
        // Opened out, it is still the same key.
        point(&mut rt, "mail-delete");
        click(&mut rt, "mail-delete");
        assert!(matches!(
            rt.state.mail.actions.front(),
            Some(MailAction::Delete(_))
        ));
        // In the junk folder the way out is named for where the letter goes.
        let mut s = fixture();
        let b = s.mail.mailbox_mut().unwrap();
        b.folders.push(Folder {
            name: "Junk".into(),
            label: "Junk".into(),
            role: Some("junk".into()),
        });
        b.folder = "Junk".into();
        let mut rt = runtime(s);
        point(&mut rt, "mail-not-junk");
        assert_eq!(words(&rt, "mail-not-junk"), ["收件箱"]);
        assert!(rt.find("mail-junk").is_none());
    }
    #[test]
    fn the_drafts_key_under_the_pointer_opens_out_and_the_rest_close() {
        let mut s = fixture();
        s.mail.reply().unwrap();
        let mut rt = runtime(s);
        let words_of = |rt: &Runtime<State>| {
            ["mail-compose-send", "mail-compose-discard"].map(|key| words(rt, key))
        };
        assert_eq!(words_of(&rt), [vec!["发送".to_owned()], vec![]]);
        let (x, y) = rt.find("mail-compose-discard").unwrap();
        rt.pointer_move(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(words_of(&rt), [vec![], vec!["放弃草稿".to_owned()]]);
        // Still under the pointer once it has opened out, so it stays open.
        let (x, y) = rt.find("mail-compose-discard").unwrap();
        rt.pointer_move(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(words_of(&rt), [vec![], vec!["放弃草稿".to_owned()]]);
        rt.pointer_move(0.0, 0.0);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(words_of(&rt), [vec!["发送".to_owned()], vec![]]);
    }
    #[test]
    fn a_draft_nobody_wrote_in_is_gone_on_the_way_back() {
        let letter = || fixture().mail.mailbox_mut().unwrap().letter.take();
        let mut rt = runtime(fixture());
        click(&mut rt, "mail-letter-reply");
        assert!(rt.state.mail.compose().is_some_and(Compose::untouched));
        click(&mut rt, "mail-card-close");
        assert!(rt.state.mail.compose().is_none());
        // The settings page's way out is the same leaving.
        let mut s = fixture();
        s.mail.reply().unwrap();
        close_settings_account(&mut s);
        assert!(s.mail.drafts.is_empty());
        // Written in, it waits, and the next letter's key says so.
        rt.state.mail.mailbox_mut().unwrap().letter = letter();
        open_card(&mut rt.state);
        click(&mut rt, "mail-letter-reply");
        let draft = rt.state.mail.compose_mut().unwrap();
        draft.text = rune::TextEdit::new("写了一句");
        draft.changed();
        click(&mut rt, "mail-card-close");
        assert!(rt.state.mail.compose().is_some());
        rt.state.mail.mailbox_mut().unwrap().letter = letter();
        open_card(&mut rt.state);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(words(&rt, "mail-letter-reply"), ["继续草稿"]);
        // A new letter is somebody's as soon as it has a subject; one from the drafts folder
        // always is.
        let new = |data: DraftData| Compose::new(data);
        assert!(new(DraftData::default()).untouched());
        let subject = DraftData {
            subject: "周报".into(),
            ..Default::default()
        };
        assert!(!new(subject.clone()).untouched());
        assert!(
            !new(DraftData {
                draft: Some("9".into()),
                ..Default::default()
            })
            .untouched()
        );
        // One that may have gone out waits to be checked, written in or not.
        assert!(
            !new(DraftData {
                reply_to: Some("1".into()),
                uncertain: true,
                ..Default::default()
            })
            .untouched()
        );
        // And only what somebody wrote comes back when the app is opened again.
        let mut untouched = fixture();
        untouched.mail.reply().unwrap();
        let mut next = fixture();
        next.mail.restore_drafts(&json!({
            "mail-1": untouched.mail.compose().unwrap().data(),
            "mail-2": subject,
        }));
        assert_eq!(next.mail.drafts.keys().collect::<Vec<_>>(), ["mail-2"]);
    }

    fn check_reply_header_edit(field: &str) {
        for settings_exit in [false, true] {
            let mut rt = runtime(fixture());
            click(&mut rt, "mail-letter-reply");
            if field == "cc" {
                click(&mut rt, "mail-show-cc");
            }
            let input = rt
                .elements()
                .into_iter()
                .find(|e| {
                    e.key.as_deref() == Some("input")
                        && e.path.contains(&format!("mail-draft-{field}-mail-1/"))
                })
                .unwrap();
            let [x, y, w, h] = input.rect;
            rt.pointer_down(x + w * 0.5, y + h * 0.5);
            rt.pointer_up(x + w * 0.5, y + h * 0.5);
            rt.ime(rune::Ime::Commit("edited@example.invalid".into()));
            rt.frame(0.0);
            let edited = rt.state.mail.compose().unwrap().data();
            assert!(rt.state.mail.compose().unwrap().text.text.is_empty());
            assert!(match field {
                "to" => edited.to.contains("edited@example.invalid"),
                "cc" => edited.cc.contains("edited@example.invalid"),
                _ => edited.subject.contains("edited@example.invalid"),
            });
            assert!(!rt.state.mail.compose().unwrap().untouched(), "{field}");
            if settings_exit {
                close_settings_account(&mut rt.state);
            } else {
                click(&mut rt, "mail-card-close");
            }
            assert_eq!(
                rt.state.mail.drafts.get("mail-1").unwrap().data(),
                edited,
                "{field}"
            );
            assert!(!rt.state.mail.writing);
            let saved = serde_json::to_string(&rt.state.mail.export_drafts()).unwrap();
            let mut restored = fixture();
            restored
                .mail
                .restore_drafts(&serde_json::from_str(&saved).unwrap());
            assert_eq!(restored.mail.compose().unwrap().data(), edited, "{field}");
            restored.mail.writing = true;
            restored.mail.leave_draft();
            assert_eq!(restored.mail.compose().unwrap().data(), edited, "{field}");
        }
    }

    #[test]
    fn reply_to_edit_survives_back_and_restore() {
        check_reply_header_edit("to");
    }

    #[test]
    fn reply_cc_edit_survives_back_and_restore() {
        check_reply_header_edit("cc");
    }

    #[test]
    fn reply_subject_edit_survives_back_and_restore() {
        check_reply_header_edit("subject");
    }

    #[test]
    fn legacy_reply_drafts_without_original_headers_are_kept() {
        for field in ["", "to", "cc", "subject"] {
            let mut s = fixture();
            s.mail.reply().unwrap();
            let mut saved = s.mail.export_drafts();
            // Old clients did not persist the original prefilled values, so even values that
            // look like an untouched reply cannot prove that it is safe to discard.
            saved["mail-1"]
                .as_object_mut()
                .unwrap()
                .remove("reply_headers");
            if !field.is_empty() {
                saved["mail-1"][field] = "legacy edit".into();
            }
            let encoded = serde_json::to_string(&saved).unwrap();
            let mut restored = fixture();
            restored
                .mail
                .restore_drafts(&serde_json::from_str(&encoded).unwrap());
            assert_eq!(restored.mail.export_drafts(), saved, "{field}");
            restored.mail.writing = true;
            restored.mail.leave_draft();
            assert_eq!(restored.mail.export_drafts(), saved, "{field}");
        }
    }
    #[test]
    fn permanent_delete_waits_for_a_separate_bound_confirmation_click() {
        let mut s = fixture();
        let b = s.mail.mailbox_mut().unwrap();
        b.folder = "Trash".into();
        let mut rt = runtime(s);
        click(&mut rt, "mail-delete");
        assert!(rt.state.mail.actions.is_empty());
        assert!(matches!(
            rt.state.mail.confirmation,
            Some(Confirmation::Delete(_))
        ));
        click(&mut rt, "mail-confirm-accept");
        assert!(matches!(
            rt.state.mail.actions.front(),
            Some(MailAction::Delete(_))
        ));
    }
    #[test]
    fn relogin_picks_the_form_by_domain() {
        for (address, pop, form) in [
            ("a@Gmail.com", false, "gmail"),
            ("a@vip.qq.com", false, "qq"),
            ("a@ymail.ne.jp", false, "yahoojp"),
            ("a@yahoo.ne.jp", false, "imap"),
            ("a@yahoo.co.uk", false, "yahoo"),
            ("a@yeah.net", false, "imap"),
            ("a@example.invalid", true, "pop"),
        ] {
            assert_eq!(provider_of(address, pop), form, "{address}");
        }
    }
    #[test]
    fn relogin_serializes_the_mail_servers_for_each_yahoo_domain() {
        for (address, pop, incoming, outgoing) in [
            (
                "owner@yahoo.ne.jp",
                false,
                "ymobileimap.mail.yahoo.ne.jp",
                "ymobilesmtp.mail.yahoo.ne.jp",
            ),
            (
                "owner@YAHOO.NE.JP",
                true,
                "ymobileimap.mail.yahoo.ne.jp",
                "ymobilesmtp.mail.yahoo.ne.jp",
            ),
            (
                "owner@yahoo.co.jp",
                false,
                "imap.mail.yahoo.co.jp",
                "smtp.mail.yahoo.co.jp",
            ),
            (
                "owner@ymail.ne.jp",
                false,
                "imap.mail.yahoo.co.jp",
                "smtp.mail.yahoo.co.jp",
            ),
        ] {
            let mut s = fixture();
            s.mail.mailbox_mut().unwrap().status = Some(MailStatus {
                address: Some(address.into()),
                protocol: if pop { "pop" } else { "imap" }.into(),
                ..Default::default()
            });
            begin_relogin(&mut s);
            assert!(s.mail.mailbox().unwrap().relogin);
            s.mail.login.password = rune::TextEdit::new("synthetic-login-only").secure();
            let body = s.mail.login.take_attempt().unwrap().body();
            assert_eq!(body["protocol"], "imap", "{address}");
            assert_eq!(body["address"], address);
            assert_eq!(body["user"], address);
            assert_eq!(body["in_host"], incoming, "{address}");
            assert_eq!(body["in_port"], "993", "{address}");
            assert_eq!(body["out_host"], outgoing, "{address}");
            assert_eq!(body["out_port"], "465", "{address}");
            if incoming == "imap.mail.yahoo.co.jp" {
                let selected = provider(&s.mail.login.provider).unwrap();
                assert_eq!(selected.secret, "Yahoo! JAPAN ID 密码");
                assert_eq!(selected.help_label, "先开启 IMAP 访问");
                assert_eq!(
                    selected.help,
                    "https://support.yahoo-net.jp/PccMail/s/article/H000007321"
                );
            }
        }
    }
    #[test]
    fn login_click_takes_password_out_of_editor_and_never_exports_it() {
        let mut s = fixture();
        s.mail.mailbox_mut().unwrap().status = Some(MailStatus::default());
        s.mail.login.provider = "gmail".into();
        s.mail.login.address = rune::TextEdit::new("owner@example.invalid");
        s.mail.login.password = rune::TextEdit::new("synthetic-login-only").secure();
        let mut rt = runtime(s);
        click(&mut rt, "mail-login-submit");
        assert!(rt.state.mail.login.password.text.is_empty());
        assert!(matches!(
            rt.state.mail.actions.front(),
            Some(MailAction::Login { .. })
        ));
        assert!(
            !rt.state
                .mail
                .export_drafts()
                .to_string()
                .contains("synthetic-login-only")
        );
    }
    #[test]
    fn outlook_asks_for_no_password_and_its_wait_can_be_left() {
        let mut s = fixture();
        s.mail.mailbox_mut().unwrap().status = Some(MailStatus::default());
        let mut rt = runtime(s);
        click(&mut rt, "mail-provider-outlook");
        assert!(rt.find("mail-login-password").is_none());
        // Without an address there is nothing to sign in as.
        click(&mut rt, "mail-microsoft");
        assert!(rt.state.mail.actions.is_empty());
        rt.state.mail.login.address = rune::TextEdit::new(" owner@outlook.example ");
        rt.frame(0.0);
        click(&mut rt, "mail-microsoft");
        assert!(matches!(
            rt.state.mail.actions.front(),
            Some(MailAction::Microsoft { address, .. }) if address == "owner@outlook.example"
        ));

        rt.state.mail.actions.clear();
        rt.state.mail.busy = false;
        rt.state.mail.microsoft = Some(MicrosoftWait {
            scope: rt.state.mail.scope().unwrap(),
            url: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize"
                .parse()
                .unwrap(),
            state: "attempt".into(),
            address: "owner@outlook.example".into(),
            next: std::time::Instant::now() + std::time::Duration::from_secs(60),
        });
        for _ in 0..2 {
            rt.frame(0.0);
            rt.settle_all();
        }
        assert!(rt.find("mail-microsoft").is_none());
        assert!(rt.find("mail-microsoft-open").is_some());
        click(&mut rt, "mail-microsoft-cancel");
        assert!(rt.state.mail.microsoft.is_none());
        assert!(rt.find("mail-microsoft").is_some());

        // A mailbox signed in at Microsoft signs in again there, whatever its domain.
        let mut s = fixture();
        s.mail.mailbox_mut().unwrap().status = Some(MailStatus {
            address: Some("owner@company.example".into()),
            protocol: "imap".into(),
            microsoft: true,
            ..Default::default()
        });
        begin_relogin(&mut s);
        assert_eq!(s.mail.login.provider, "outlook");
        assert_eq!(s.mail.login.address.text, "owner@company.example");
    }
    #[test]
    fn carry_to_chat_only_queues_attachment_conversion_not_a_message() {
        let mut rt = runtime(fixture());
        click(&mut rt, "mail-to-chat");
        assert!(matches!(
            rt.state.mail.actions.front(),
            Some(MailAction::ToChat { .. })
        ));
        assert!(rt.state.actions.is_empty());
    }
    #[test]
    fn bot_mailbox_switch_uses_grant_action_without_an_approval_override() {
        let mut s = fixture();
        s.mail.mailbox_mut().unwrap().status = Some(
            serde_json::from_value(json!({"address":"owner@example.invalid", "bots":[]})).unwrap(),
        );
        s.mail.ui.settings_page = true;
        let mut rt = runtime(s);
        // Folded until asked for; open, every Bot has a row with its own switch.
        assert!(rt.find("mail-grant-chatbot").is_none());
        click(&mut rt, "mail-grants");
        click(&mut rt, "mail-grant-chatbot");
        assert!(matches!(
            rt.state.mail.actions.front(),
            Some(MailAction::Grant { on: true, bot, .. }) if bot == "chatbot"
        ));
        assert!(rt.state.actions.is_empty());
        // Once the mailbox's own list names the Bot, its switch is on and takes it back.
        rt.state.mail.actions.clear();
        rt.state.mail.busy = false;
        let b = rt.state.mail.mailbox_mut().unwrap();
        b.status = Some(
            serde_json::from_value(json!({"address":"owner@example.invalid", "bots":["chatbot"]}))
                .unwrap(),
        );
        rt.frame(0.0);
        click(&mut rt, "mail-grant-chatbot");
        assert!(matches!(
            rt.state.mail.actions.front(),
            Some(MailAction::Grant { on: false, .. })
        ));
    }
    #[test]
    fn missing_mailbox_grants_never_look_like_an_off_switch() {
        let mut s = fixture();
        s.mail.ui.settings_page = true;
        s.mail.mailbox_mut().unwrap().status =
            Some(serde_json::from_value(json!({"address":"owner@example.invalid"})).unwrap());
        let mut rt = runtime(s);
        click(&mut rt, "mail-grants");
        assert!(rt.find("mail-grant-chatbot").is_none());
        assert!(rt.elements().iter().any(|e| {
            e.text.as_deref() == Some("请更新主服务器后查看和修改邮箱的 Bot 授权。")
        }));
        assert!(rt.state.mail.actions.is_empty());
        assert!(rt.state.actions.is_empty());
    }
    #[test]
    fn every_folder_is_a_tab_or_waits_under_other_folders() {
        let folder = |name: &str, role: Option<&str>| Folder {
            name: name.into(),
            label: name.into(),
            role: role.map(str::to_owned),
        };
        let mut s = fixture();
        let b = s.mail.mailbox_mut().unwrap();
        b.folders = vec![
            folder("INBOX", Some("inbox")),
            folder("INBOX.Notes", None),
            folder("INBOX.sent-box", None),
            folder("INBOX.Junk", Some("junk")),
            folder("INBOX.Trash", Some("trash")),
        ];
        b.folder = "INBOX".into();
        b.letter = None;
        let mut rt = runtime(s);
        // Junk and the two with names of their own are not tabs, so the menu holds them.
        assert!(rt.find("mail-folder-INBOX.Trash").is_some());
        assert!(rt.find("mail-folder-INBOX.sent-box").is_none());
        click(&mut rt, "mail-folders-more-mail-1");
        assert_eq!(rt.state.panel.as_deref(), Some(FOLDERS_MENU));
        for name in ["INBOX.Notes", "INBOX.sent-box", "INBOX.Junk"] {
            assert!(rt.find(&format!("mail-other-{name}")).is_some(), "{name}");
        }
        assert!(rt.find("mail-other-INBOX.Trash").is_none());
        // Pressed, one opens and the menu goes.
        click(&mut rt, "mail-other-INBOX.sent-box");
        assert_eq!(rt.state.panel, None);
        assert_eq!(rt.state.mail.mailbox().unwrap().folder, "INBOX.sent-box");
        // Carried from the menu up into the row of tabs, it is pinned there.
        rt.state.mail.actions.clear();
        rt.state.mail.busy = false;
        click(&mut rt, "mail-folders-more-mail-1");
        rt.frame(0.0);
        let (x, y) = rt.find("mail-other-INBOX.sent-box").unwrap();
        let (to_x, to_y) = rt.find("mail-folder-INBOX").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_move(x - 40.0, y - 40.0);
        rt.frame(0.0);
        assert_eq!(
            rt.state
                .mail
                .folder_drag
                .as_ref()
                .map(|(_, name)| name.as_str()),
            Some("sent-box")
        );
        rt.pointer_move(to_x + 30.0, to_y);
        rt.pointer_up(to_x + 30.0, to_y);
        rt.frame(0.0);
        assert_eq!(rt.state.mail.folder_drag, None);
        assert_eq!(rt.state.panel, None);
        assert!(matches!(
            rt.state.mail.actions.front(),
            Some(MailAction::Settings { settings, .. })
                if settings == &json!({"pins": ["INBOX.sent-box"]})
        ));
        let b = rt.state.mail.mailbox_mut().unwrap();
        b.status.as_mut().unwrap().pins = vec!["INBOX.sent-box".into()];
        let b = rt.state.mail.mailbox().unwrap();
        let tabs = tab_folders(b);
        assert_eq!(
            tabs.iter().map(|f| folder_title(f)).collect::<Vec<_>>(),
            ["收件箱", "回收站", "sent-box"]
        );
        assert_eq!(other_folders(b, &tabs).len(), 2);
    }

    fn docked_inbox() -> State {
        let mut s = fixture();
        s.panel = None;
        s.mail.card = None;
        s.bots = vec![json!({"id": "main", "main": true, "name": "Bot"})];
        s.selected = Some("main".into());
        s.backend_session = Some(1);
        let b = s.mail.mailbox_mut().unwrap();
        b.letter = None;
        b.folders.push(Folder {
            name: "Archive".into(),
            label: "Archive".into(),
            role: Some("archive".into()),
        });
        b.pages.insert(
            b.key(),
            Page {
                list: vec![
                    Summary {
                        id: "1".into(),
                        from: Some("Alice <alice@example.com>".into()),
                        to: Some("me@example.com".into()),
                        subject: Some("Invoice #42".into()),
                        date: Some("2026-04-01T10:00:00Z".into()),
                        seen: Some(false),
                        flagged: Some(false),
                    },
                    Summary {
                        id: "2".into(),
                        from: Some("Bob <bob@example.com>".into()),
                        to: Some("me@example.com".into()),
                        subject: Some("Starred note".into()),
                        date: Some("2026-04-02T11:00:00Z".into()),
                        seen: Some(true),
                        flagged: Some(true),
                    },
                ],
                more: false,
            },
        );
        s
    }

    fn detached_inbox() -> rune::Runtime<State> {
        let size = (1180.0, 800.0);
        let mut rt = rune::App::new(rune::AppSpec::new(
            "Workbench",
            size,
            docked_inbox,
            crate::view::view,
        ))
        .headless_runtime(size, Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(folders_anchor(&rt.state).is_some());
        rt.update(|s, tx| crate::view::island_dock::fixture_detach(s, "mail-1", tx));
        rt.frame(0.0);
        assert!(folders_anchor(&rt.state).is_some());
        rt
    }

    #[test]
    fn detached_mail_html_follows_the_open_card() {
        let mut rt = detached_inbox();
        rt.state.mail.mailbox_mut().unwrap().letter = Some(Letter {
            id: "1".into(),
            html: true,
            ..Default::default()
        });
        open_card(&mut rt.state);
        let pages = crate::view::island_dock::requests(&rt.state);
        assert_eq!(pages.len(), usize::from(PAGES));
        if PAGES {
            assert_eq!(pages[0].0, "mail-1");
        }
        rt.state.panel = None;
        assert!(crate::view::island_dock::requests(&rt.state).is_empty());
    }

    #[test]
    fn detached_mail_opens_a_separate_card() {
        let mut rt = detached_inbox();
        let key = rt.shared_window_keys()[0].to_owned();
        rt.with_window(&key, |w| click(w, "mail-write")).unwrap();
        rt.frame(0.0);
        assert_eq!(rt.state.mail.card.as_deref(), Some("mail-1"));
        assert!(rt.find("mail-card").is_none());
        assert!(rt.find("mail-widget-mail-1").is_none());
        let card = rt.state.popouts.panel().unwrap().key().to_owned();
        assert_ne!(key, card);
        rt.with_window(&card, |w| {
            w.frame(0.0);
            assert!(w.find("mail-card").is_some());
        })
        .unwrap();
    }

    #[test]
    fn search_bar_submits_query_and_escape_or_clear_restores_folder() {
        let _guard = crate::desktop::TEXT_OVERLAY_TEST_LOCK.lock().unwrap();
        let mut rt = runtime(docked_inbox());
        rt.frame(0.0);
        assert!(rt.find("mail-search").is_some());
        assert!(rt.find("mail-search-clear").is_none());

        click(&mut rt, "mail-search/value/input");
        rt.ime(rune::Ime::Commit("invoice".into()));
        rt.frame(0.0);
        assert!(rt.find("mail-search-clear").is_some());

        rt.key(rune::KeyEvent {
            key: rune::Key::Enter,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(rt.state.mail.mailbox().unwrap().query, "invoice");
        assert!(matches!(
            rt.state.mail.actions.pop_front(),
            Some(MailAction::Refresh { q, loaded: 0, .. }) if q == "invoice"
        ));
        rt.state.mail.busy = false;

        // Empty search results render a dedicated empty state.
        let b = rt.state.mail.mailbox_mut().unwrap();
        let key = b.key();
        b.pages.insert(key, Page::default());
        rt.settle_all();
        rt.frame(0.0);
        let expected_empty = tr("没有找到匹配的邮件");
        assert!(
            rt.elements()
                .iter()
                .any(|el| el.text.as_deref() == Some(expected_empty.as_str()))
        );

        // Escape clears the active search and refreshes back to the full folder.
        rt.key(rune::KeyEvent {
            key: rune::Key::Escape,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(rt.state.mail.mailbox().unwrap().query, "");
        assert_eq!(rt.state.mail.mailbox().unwrap().search.text, "");
        assert!(matches!(
            rt.state.mail.actions.pop_front(),
            Some(MailAction::Refresh { q, loaded: 0, .. }) if q.is_empty()
        ));
        rt.state.mail.busy = false;
        rt.frame(0.0);

        // Clear button also clears active search and refreshes.
        click(&mut rt, "mail-search/value/input");
        rt.ime(rune::Ime::Commit("bob".into()));
        rt.key(rune::KeyEvent {
            key: rune::Key::Enter,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        rt.state.mail.actions.clear();
        rt.state.mail.busy = false;
        rt.frame(0.0);
        click(&mut rt, "mail-search-clear");
        assert_eq!(rt.state.mail.mailbox().unwrap().query, "");
        assert!(matches!(
            rt.state.mail.actions.pop_front(),
            Some(MailAction::Refresh { q, loaded: 0, .. }) if q.is_empty()
        ));
    }

    #[test]
    fn star_toggle_on_row_and_letter_and_starred_filter() {
        let mut rt = runtime(docked_inbox());
        rt.frame(0.0);

        // Starring row 1 preserves read state (`seen: None`).
        click(&mut rt, "mail-star-1");
        assert!(matches!(
            rt.state.mail.actions.pop_front(),
            Some(MailAction::Mark { ids, seen: None, flagged: Some(true), .. }) if ids == ["1"]
        ));
        rt.state.mail.busy = false;
        rt.frame(0.0);

        // Switching to the Starred filter shows only flagged rows from the folder.
        click(&mut rt, "mail-filter-Starred");
        assert_eq!(rt.state.mail.mailbox().unwrap().filter, Filter::Starred);
        assert!(rt.find("mail-message-1").is_none());
        assert!(rt.find("mail-message-2").is_some());

        // Switching back to All shows both rows again.
        click(&mut rt, "mail-filter-All");
        assert!(rt.find("mail-message-1").is_some());
        assert!(rt.find("mail-message-2").is_some());

        // Starred filter with 0 starred rows on page 1 still renders mail-older when page.more is true.
        let mut s_more = docked_inbox();
        {
            let b = s_more.mail.mailbox_mut().unwrap();
            let key = b.key();
            let page = b.pages.get_mut(&key).unwrap();
            for row in &mut page.list {
                row.flagged = Some(false);
            }
            page.more = true;
            b.filter = Filter::Starred;
        }
        let mut more_rt = runtime(s_more);
        more_rt.frame(0.0);
        assert!(more_rt.find("mail-older").is_some());
        more_rt.frame(0.0);
        assert!(matches!(
            more_rt.state.mail.actions.pop_front(),
            Some(MailAction::List {
                skip: 2,
                filter: Filter::Starred,
                ..
            })
        ));
        more_rt.update(|s, _| {
            s.mail.busy = false;
            s.mail.error = Some("timeout".into());
        });
        more_rt.frame(0.0);
        assert!(more_rt.find("mail-older-retry").is_some());

        // Letter header also has a Star toggle that leaves `seen` untouched.
        let mut s = fixture();
        s.mail
            .mailbox_mut()
            .unwrap()
            .letter
            .as_mut()
            .unwrap()
            .flagged = Some(true);
        let mut card_rt = runtime(s);
        click(&mut card_rt, "mail-letter-star");
        assert!(matches!(
            card_rt.state.mail.actions.pop_front(),
            Some(MailAction::Mark { ids, seen: None, flagged: Some(false), .. }) if ids == ["1"]
        ));
    }

    #[test]
    fn reply_all_and_forward_initialize_drafts_cleanly() {
        let mut s = fixture();
        let l = s.mail.mailbox_mut().unwrap().letter.as_mut().unwrap();
        l.from = Some("Alice <alice@example.com>".into());
        l.reply_to = "Alice <alice@example.com>".into();
        l.to = vec![
            "owner@example.invalid".into(),
            "Bob <bob@example.com>".into(),
        ];
        l.cc = vec![
            "Carol <carol@example.com>".into(),
            "OWNER@EXAMPLE.INVALID".into(),
        ];
        l.subject = Some("Launch Plan".into());
        l.text = "See details.".into();
        l.message_id = Some("<msg-1@example.com>".into());
        let mut rt = runtime(s);
        assert!(rt.find("mail-letter-reply-all").is_some());
        assert!(rt.find("mail-letter-forward").is_some());

        // Reply-All populates sender + other To, excludes own mailbox address, and sets CC + quote.
        click(&mut rt, "mail-letter-reply-all");
        let draft = rt.state.mail.compose().expect("reply-all draft");
        assert_eq!(
            draft.to.text,
            "Alice <alice@example.com>, Bob <bob@example.com>"
        );
        assert_eq!(draft.cc.text, "Carol <carol@example.com>");
        assert_eq!(draft.subject.text, "Re: Launch Plan");
        assert_eq!(draft.reply_to.as_deref(), Some("1"));
        assert_eq!(draft.in_reply_to.as_deref(), Some("<msg-1@example.com>"));
        assert!(draft.text.text.contains("> See details."));

        // Forward opens with empty To, `Fwd: ` subject, and formatted original header + body.
        rt.state.mail.drafts.clear();
        rt.state.mail.ui.writing = false;
        rt.frame(0.0);
        click(&mut rt, "mail-letter-forward");
        let draft = rt.state.mail.compose().expect("forward draft");
        assert!(draft.to.text.is_empty());
        assert_eq!(draft.subject.text, "Fwd: Launch Plan");
        assert!(draft.text.text.contains("Forwarded message"));
        assert!(draft.text.text.contains("From: Alice <alice@example.com>"));
        assert!(draft.text.text.contains("See details."));

        // Forward avoids duplicate `Fwd:` prefix, and single-recipient mail hides Reply-All.
        let mut s = fixture();
        let l = s.mail.mailbox_mut().unwrap().letter.as_mut().unwrap();
        l.to = vec!["me@example.com".into()];
        l.cc.clear();
        l.subject = Some("Fwd: Already Forwarded".into());
        let mut single_rt = runtime(s);
        assert!(single_rt.find("mail-letter-reply-all").is_none());
        click(&mut single_rt, "mail-letter-forward");
        assert_eq!(
            single_rt.state.mail.compose().unwrap().subject.text,
            "Fwd: Already Forwarded"
        );
    }

    #[test]
    fn row_context_menu_and_multiselect_actions() {
        let mut s = docked_inbox();
        let unread_labels: Vec<&str> = menu_items(&s, "mail-1", "1")
            .into_iter()
            .map(|(label, _, _)| label)
            .collect();
        assert_eq!(
            unread_labels,
            ["标为已读", "标星", "归档", "引用摘要到聊天", "删除"]
        );

        let read_starred_labels: Vec<&str> = menu_items(&s, "mail-1", "2")
            .into_iter()
            .map(|(label, _, _)| label)
            .collect();
        assert_eq!(
            read_starred_labels,
            ["标为未读", "取消标星", "归档", "引用摘要到聊天", "删除"]
        );

        // POP3 mailboxes omit read/unread, star, and archive actions.
        let mut pop_state = docked_inbox();
        pop_state
            .mail
            .mailbox_mut()
            .unwrap()
            .status
            .as_mut()
            .unwrap()
            .protocol = "pop".into();
        let pop_labels: Vec<&str> = menu_items(&pop_state, "mail-1", "1")
            .into_iter()
            .map(|(label, _, _)| label)
            .collect();
        assert_eq!(pop_labels, ["引用摘要到聊天", "彻底删除"]);

        // quote_mails_to_chat must not match a same-UID summary from another folder.
        let mut cross_folder = docked_inbox();
        {
            let b = cross_folder.mail.mailbox_mut().unwrap();
            b.pages.insert(
                "Sent\0All\0".into(),
                Page {
                    list: vec![Summary {
                        id: "99".into(),
                        from: Some("Other <other@example.com>".into()),
                        subject: Some("Secret Sent Subject".into()),
                        ..Default::default()
                    }],
                    more: false,
                },
            );
        }
        quote_mails_to_chat(&mut cross_folder, "mail-1", &["99".into()]);
        let cf_scope = cross_folder.composition_scope().unwrap();
        let cf_reply = cross_folder
            .composition
            .references(&cf_scope.conversation)
            .reply
            .expect("staged fallback quote");
        assert!(!cf_reply.text.contains("Secret Sent Subject"));

        let (_, enabled, quote_pick) = menu_items(&s, "mail-1", "1")
            .into_iter()
            .find(|(label, _, _)| *label == "引用摘要到聊天")
            .unwrap();
        assert!(enabled);
        let mut tx = rune::Tx::default();
        quote_pick(&mut s, &mut tx);
        let scope = s.composition_scope().unwrap();
        let reply = s
            .composition
            .references(&scope.conversation)
            .reply
            .expect("staged quote");
        assert!(reply.text.contains("Invoice #42"));
        assert!(reply.text.contains("Alice"));

        // Multi-select toolbar exposes read/unread, star, archive, delete, and quote to chat.
        let b = s.mail.mailbox_mut().unwrap();
        b.selecting = true;
        b.selected.insert("1".into());
        let mut rt = runtime(s);
        rt.frame(0.0);
        for key in [
            "mail-mark-true",
            "mail-mark-false",
            "mail-mark-star",
            "mail-select-archive",
            "mail-delete",
            "mail-select-to-chat",
        ] {
            assert!(rt.find(key).is_some(), "missing {key}");
        }
        click(&mut rt, "mail-mark-false");
        assert!(matches!(
            rt.state.mail.actions.pop_front(),
            Some(MailAction::Mark { ids, seen: Some(false), flagged: None, .. }) if ids == ["1"]
        ));
        rt.state.mail.busy = false;
        rt.frame(0.0);
        click(&mut rt, "mail-select-archive");
        assert!(matches!(
            rt.state.mail.actions.pop_front(),
            Some(MailAction::Move { ids, to, .. }) if ids == ["1"] && to == "Archive"
        ));
    }

    #[test]
    fn static_mail_head_renders_no_hover_fill() {
        let mut rt = runtime(fixture());
        let rect = rt.presented("mail-head").expect("mail-head").0;
        let head_fills = |rt: &Runtime<State>| {
            rt.instances
                .iter()
                .filter(|inst| {
                    let [x, y, w, h] = inst.rect;
                    inst.params[1] == 0.0
                        && inst.fill[3] > 0.01
                        && (x - rect[0]).abs() < 1.0
                        && (y - rect[1]).abs() < 1.0
                        && (w - rect[2]).abs() < 1.0
                        && (h - rect[3]).abs() < 1.0
                })
                .count()
        };
        let before = head_fills(&rt);
        rt.pointer_move(rect[0] + 16.0, rect[1] + rect[3] * 0.5);
        for _ in 0..8 {
            rt.frame(0.05);
        }
        assert_eq!(
            head_fills(&rt),
            before,
            "static mail-head must not gain a hover fill under the pointer"
        );
    }

    #[test]
    fn settings_offer_only_folders_that_can_become_tabs() {
        let mut s = fixture();
        s.mail.ui.settings_page = true;
        let rt = runtime(s);
        for role in ["sent", "trash", "archive"] {
            assert!(rt.find(&format!("mail-role-{role}")).is_some(), "{role}");
        }
        // Drafts and junk never become tabs, so a box for them would change nothing.
        for role in ["drafts", "junk"] {
            assert!(rt.find(&format!("mail-role-{role}")).is_none(), "{role}");
        }
        // Save sits under the name and signature it saves, above the boxes that save themselves.
        let save = rt.presented("mail-save-settings").unwrap().0;
        let sent = rt.presented("mail-role-sent").unwrap().0;
        assert!(
            save[1] < sent[1],
            "save {save:?} below the folder boxes {sent:?}"
        );
    }

    #[test]
    fn bulk_actions_wrap_inside_a_narrow_widget() {
        const WIDE: f32 = 244.0;
        fn narrow(s: &State, _: &mut Cx<State>) -> El {
            let k = Kit::neutral(false);
            let id = s.mail.current.clone().unwrap_or_default();
            el().size(1200.0, 2000.0)
                .child(widget(s, &k, &id).w(WIDE).h(2000.0))
        }
        let mut s = docked_inbox();
        let b = s.mail.mailbox_mut().unwrap();
        b.selecting = true;
        b.selected.insert("1".into());
        let mut rt = Runtime::new(s, narrow, (1200.0, 2000.0), Env::new(false, 1.0));
        for _ in 0..4 {
            rt.frame(0.0);
        }
        rt.settle_all();
        rt.frame(0.0);
        for key in ["mail-delete", "mail-select-to-chat"] {
            let rect = rt
                .presented(key)
                .unwrap_or_else(|| panic!("missing {key}"))
                .0;
            assert!(
                rect[0] + rect[2] <= WIDE + 0.5,
                "{key} runs past the widget: {rect:?}"
            );
        }
    }

    #[test]
    fn a_letter_date_is_written_in_the_owner_language() {
        let full = |language| when(Some("2026-11-09T12:00:00Z"), language, true);
        assert!(full("zh").starts_with("2026年11月"), "{}", full("zh"));
        assert!(full("en").starts_with("November "), "{}", full("en"));
    }
}
