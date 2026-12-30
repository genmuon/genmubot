//! Bot Details' Telegram, Slack, Discord and Feishu: the owner's own bot or app, its tokens,
//! and what pairs a private chat. Tokens never enter a status or persisted edit.
use super::*;
use crate::bot_operations::{Channel, ChannelAction, telegram_look, valid_channel_tokens};
use crate::model::JsonExt;
use genmubot_client_core::i18n::{t, t_server};
use std::{sync::mpsc, thread};

const CORE_CHANNELS: [Channel; 3] = [Channel::Telegram, Channel::Slack, Channel::Discord];
const ALL_CHANNELS: [Channel; 4] = [
    Channel::Telegram,
    Channel::Slack,
    Channel::Discord,
    Channel::Feishu,
];

fn available_channels(s: &State) -> &'static [Channel] {
    if s.hooks.policy().includes_feishu_channel {
        &ALL_CHANNELS
    } else {
        &CORE_CHANNELS
    }
}

#[derive(Default)]
struct Form {
    open: bool,
    collapsed: bool,
    token: TextEdit,
    app_token: TextEdit,
    failure: Option<String>,
    /// Telegram's alone from here: the window that makes its bot, and the portrait drawn for it.
    creating: Option<String>,
    tried_look: Option<String>,
    photo: Option<Photo>,
    /// The failure is the portrait's, which can be tried again.
    photo_failed: bool,
}

impl Form {
    fn fail(&mut self, message: String, photo: bool) {
        self.failure = Some(message);
        self.photo_failed = photo;
    }
}

struct Photo {
    bot: String,
    session: u32,
    look: String,
    result: mpsc::Receiver<Option<Vec<u8>>>,
}

#[derive(Default)]
pub(super) struct ChannelState {
    telegram: Form,
    slack: Form,
    discord: Form,
    feishu: Form,
}

impl ChannelState {
    fn form(&self, channel: Channel) -> &Form {
        match channel {
            Channel::Telegram => &self.telegram,
            Channel::Slack => &self.slack,
            Channel::Discord => &self.discord,
            Channel::Feishu => &self.feishu,
        }
    }

    fn form_mut(&mut self, channel: Channel) -> &mut Form {
        match channel {
            Channel::Telegram => &mut self.telegram,
            Channel::Slack => &mut self.slack,
            Channel::Discord => &mut self.discord,
            Channel::Feishu => &mut self.feishu,
        }
    }

    #[cfg(test)]
    pub(super) fn form_token_focused(&self, channel: Channel) -> bool {
        self.form(channel).token.focused
    }
}

fn has_app_token(channel: Channel) -> bool {
    matches!(channel, Channel::Slack | Channel::Feishu)
}

fn token_is_secure(channel: Channel, app: bool) -> bool {
    app || channel != Channel::Feishu
}

pub(super) fn supported(bot: &Value) -> bool {
    bot["special"].is_null() && bot["provider"] != "room" && !bot["members"].is_array()
}

fn active(s: &State) -> bool {
    super::showing(s) && s.bot_details.tab == Some(Tab::Channels)
}

fn current(s: &State, bot: &str) -> bool {
    s.ready && active(s) && s.bot_details.bot.as_deref() == Some(bot)
}

pub(super) fn reset(s: &mut State) {
    s.bot_details.channels = ChannelState::default();
}

fn slug(channel: Channel) -> &'static str {
    channel.slug()
}

fn resource(bot: &str, channel: Channel) -> Resource {
    Resource::Channel {
        bot: bot.into(),
        channel,
    }
}

pub(super) fn forget(s: &mut State, bot: &str) {
    for &channel in available_channels(s) {
        s.panel_cache.remove(&resource(bot, channel).path());
    }
}

pub(super) fn read(s: &mut State, bot: &str) {
    for &channel in available_channels(s) {
        read_one(s, bot, channel);
    }
}

fn read_one(s: &mut State, bot: &str, channel: Channel) {
    if !current(s, bot) {
        return;
    }
    let action = BotAction::Channel {
        bot: bot.into(),
        channel,
        operation: ChannelAction::Read,
    };
    request(s, action, resource(bot, channel));
}

/// What only Telegram is asked: to make its bot, and to wear the Bot's look.
fn telegram_action(s: &mut State, bot: &str, operation: ChannelAction) {
    if current(s, bot) && !locked(s) {
        s.bot_details.channels.telegram.failure = None;
        queue(
            s,
            BotAction::Channel {
                bot: bot.into(),
                channel: Channel::Telegram,
                operation,
            },
        );
    }
}

fn connect(s: &mut State, bot: &str, channel: Channel) {
    let form = s.bot_details.channels.form(channel);
    if !current(s, bot)
        || locked(s)
        || form.token.preedit().is_some()
        || (has_app_token(channel) && form.app_token.preedit().is_some())
    {
        return;
    }
    let token = form.token.text.trim().to_owned();
    let app_token = if has_app_token(channel) {
        form.app_token.text.trim().to_owned()
    } else {
        String::new()
    };
    if token.is_empty() {
        super::super::field::ask_for(s, &format!("{}-token", slug(channel)), move |s| {
            &mut s.bot_details.channels.form_mut(channel).token
        });
        return;
    }
    if has_app_token(channel) && app_token.is_empty() {
        super::super::field::ask_for(s, &format!("{}-app-token", slug(channel)), move |s| {
            &mut s.bot_details.channels.form_mut(channel).app_token
        });
        return;
    }
    let form = s.bot_details.channels.form_mut(channel);
    if !valid_channel_tokens(channel, &token, &app_token) {
        form.fail(tr(channel.invalid_token_message()), false);
        return;
    }
    form.token = if token_is_secure(channel, false) {
        TextEdit::new("").secure()
    } else {
        TextEdit::new("")
    };
    form.app_token = TextEdit::new("").secure();
    form.failure = None;
    queue(
        s,
        BotAction::Channel {
            bot: bot.into(),
            channel,
            operation: ChannelAction::Connect { token, app_token },
        },
    );
}

/// Only the one page each reply is meant to name.
fn page(value: &str, host: &str, path: &str) -> Option<String> {
    let url = url::Url::parse(value).ok()?;
    (value.len() <= 8192
        && url.scheme() == "https"
        && url.host_str() == Some(host)
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && url.path() == path)
        .then(|| url.to_string())
}

fn allowed_part(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn telegram_url(value: &str) -> Option<url::Url> {
    if value.len() > 1024 {
        return None;
    }
    let url = url::Url::parse(value).ok()?;
    (url.scheme() == "https"
        && url.host_str() == Some("t.me")
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

fn create_link(value: &str) -> Option<String> {
    let url = telegram_url(value)?;
    let mut path = url.path_segments()?;
    if path.next()? != "newbot"
        || !allowed_part(path.next()?)
        || !allowed_part(path.next()?)
        || path.next().is_some()
    {
        return None;
    }
    let mut query = url.query_pairs();
    let (name, _) = query.next()?;
    (name == "name" && query.next().is_none()).then(|| url.to_string())
}

fn pairing_link(value: &str, username: &str) -> Option<String> {
    if !allowed_part(username) {
        return None;
    }
    let url = telegram_url(value)?;
    if url.path() != format!("/{username}") {
        return None;
    }
    let mut query = url.query_pairs();
    let (key, code) = query.next()?;
    (key == "start" && allowed_part(&code) && query.next().is_none()).then(|| url.to_string())
}

fn feishu_open_link(value: &str) -> Option<String> {
    page(value, "applink.feishu.cn", "/client/bot/open")
        .or_else(|| page(value, "applink.larksuite.com", "/client/bot/open"))
        .or_else(|| page(value, "applink.feishu.cn", "/client/chat/open"))
        .or_else(|| page(value, "applink.larksuite.com", "/client/chat/open"))
}

fn feishu_create_link(value: &str) -> Option<String> {
    page(value, "open.feishu.cn", "/app").or_else(|| page(value, "open.larksuite.com", "/app"))
}

fn open_link(s: &State, k: &Kit, id: &str, key: &str, label: &str, link: String) -> El {
    let bot = id.to_owned();
    button(k, key, tr(label), !current(s, id), move |s| {
        if current(s, &bot) {
            s.dispatch(Action::OpenUrl(link.clone()));
        }
    })
    .self_start()
}

fn linked_data<'a>(s: &'a State, id: &str, channel: Channel) -> Option<&'a Value> {
    let slug = slug(channel);
    s.panel_cache
        .get(&resource(id, channel).path())
        .map(|data| &data[slug])
        .filter(|linked| linked.is_object())
}

fn close_other_idle_forms(s: &mut State, id: &str, keep: Channel) {
    for &other in available_channels(s) {
        if other == keep || linked_data(s, id, other).is_some() {
            continue;
        }
        let form = s.bot_details.channels.form_mut(other);
        if form.open
            && form.creating.is_none()
            && form.token.text.trim().is_empty()
            && form.app_token.text.trim().is_empty()
        {
            *form = Form::default();
            s.bot_details.errors.remove(&resource(id, other).path());
        }
    }
}

fn channel_mark(channel: Channel, k: &Kit) -> El {
    let slug = slug(channel);
    if super::super::panels::connections::brands::has_mark(slug) {
        return super::super::panels::connections::brands::mark_sized(slug, 16.0, k);
    }
    if channel == Channel::Telegram {
        return row().size(16.0, 16.0).center().a11y_hidden().child(
            rune::icon(&super::super::icons::SEND, 16.0)
                .color(crate::theme::parse("#26A5E4").unwrap_or(k.c.text_accent)),
        );
    }
    let initial = channel
        .label()
        .chars()
        .next()
        .map(|c| c.to_ascii_uppercase().to_string())
        .unwrap_or_else(|| "?".into());
    row()
        .size(16.0, 16.0)
        .center()
        .radius(crate::theme::radius::SM)
        .fill(crate::theme::tint(k))
        .a11y_hidden()
        .child(
            text(initial)
                .font(font(k, 12.0, 600.0))
                .color(k.c.text_weak),
        )
}

fn status_line(words: String, tone: Option<super::super::badge::Tone>, k: &Kit) -> El {
    use super::super::badge::Tone;
    use crate::theme::{Kind, status};
    let Some(tone) = tone else {
        return text(words)
            .font(font(k, 12.0, 400.0).lh(crate::theme::line(k, 16.0)))
            .color(k.c.text_muted)
            .max_lines(1)
            .truncate();
    };
    let (dot, ink) = match tone {
        Tone::Plain => (k.c.text_muted.alpha(0.6), k.c.text_muted),
        Tone::Iris => (k.c.bg_accent, k.c.text_muted),
        Tone::Success => (status(k.dark, Kind::Success).fill, k.c.text_weak),
        Tone::Warning => (status(k.dark, Kind::Warning).fill, k.c.warning.fg),
        Tone::Danger => (status(k.dark, Kind::Danger).fill, k.c.danger.fg),
    };
    row()
        .role("status")
        .label(words.clone())
        .gap(5.0)
        .center_y()
        .min_w(0.0)
        .child(
            el().size(6.0, 6.0)
                .radius(crate::theme::radius::PILL)
                .fill(dot),
        )
        .child(
            text(words)
                .font(font(k, 12.0, 400.0).lh(crate::theme::line(k, 16.0)))
                .color(ink)
                .max_lines(1)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
}

fn start(s: &State, k: &Kit, id: &str, channel: Channel) -> El {
    let target = id.to_owned();
    let telegram = channel == Channel::Telegram;
    let label = channel.label();
    button(
        k,
        format!("{}-connect", slug(channel)),
        tr("连接"),
        if telegram { locked(s) } else { !s.ready },
        move |s| {
            if telegram {
                close_other_idle_forms(s, &target, channel);
                telegram_action(s, &target, ChannelAction::Create);
            } else if current(s, &target) {
                close_other_idle_forms(s, &target, channel);
                *s.bot_details.channels.form_mut(channel) = Form {
                    open: true,
                    ..Default::default()
                };
            }
        },
    )
    .label(t("连接 {0}", &[&label]))
}

pub(super) fn section(s: &State, k: &Kit, bot: &Value) -> El {
    let id = bot["id"].as_str().unwrap_or("");
    let mut ordered = available_channels(s).to_vec();
    // Connected channels appear first; do not live-reorder unlinked rows on click.
    ordered.sort_by_key(|&channel| linked_data(s, id, channel).is_none());
    let mut list = crate::theme::card(k).min_w(0.0);
    for (index, channel) in ordered.into_iter().enumerate() {
        list = list.child(channel_item(s, k, id, channel, index > 0));
    }
    list.key("bot-channels-card").w_full()
}

fn channel_item(s: &State, k: &Kit, id: &str, channel: Channel, divider: bool) -> El {
    use super::super::badge::Tone;
    let path = resource(id, channel).path();
    let slug = slug(channel);
    let channel_label = channel.label();
    let form = s.bot_details.channels.form(channel);
    let data = s.panel_cache.get(&path);
    let linked = data
        .map(|data| &data[slug])
        .filter(|linked| linked.is_object());
    let read_error = s.bot_details.errors.contains_key(&path);
    let read_failed = linked.is_none()
        && read_error
        && !form.open
        && form.creating.is_none()
        && form.failure.is_none();
    let has_action_error = form.failure.is_some() || (read_error && !read_failed);
    let unlinked_active = linked.is_none()
        && !read_failed
        && (form.open || form.creating.is_some() || has_action_error);

    let mut row_toggle: Option<(String, String, bool)> = None;
    let (status_el, action_el, expanded_body) = if let Some(linked) = linked {
        let (words, tone) = if !linked["error"].is_null() {
            (tr("令牌失效"), Tone::Danger)
        } else if linked["paired"] == true {
            (tr("已连接"), Tone::Success)
        } else {
            (tr("待配对"), Tone::Warning)
        };
        let account = match channel {
            Channel::Telegram => linked["username"]
                .as_str()
                .filter(|username| allowed_part(username))
                .map(|username| format!("@{username}")),
            _ => linked.str_nonempty("name").map(str::to_owned),
        };
        let status = status_line(words.clone(), Some(tone), k);
        let status = if let Some(account) = account {
            row()
                .role("status")
                .label(format!("{words}, {account}"))
                .gap(8.0)
                .center_y()
                .child(status.a11y_hidden())
                .child(
                    status_line(account, None, k)
                        .shrink()
                        .min_w(0.0)
                        .a11y_hidden(),
                )
        } else {
            status
        };
        let expanded = !form.collapsed;
        let caption = tr(if expanded { "收起" } else { "展开" });
        row_toggle = Some((
            format!("{slug}-manage"),
            format!("{caption} {channel_label}"),
            expanded,
        ));
        let chevron = crate::view::disclosure_chevron(k, expanded);
        let detail = expanded.then(|| body(s, k, id, channel, data, Some(linked)));
        (status, chevron, detail)
    } else if read_failed {
        let waiting = !s.ready || s.bot_details.reading.contains(&path);
        let bot = id.to_owned();
        let status = status_line(tr("加载失败"), Some(Tone::Danger), k);
        let retry = super::super::compact_off(
            format!("{slug}-read-again"),
            tr("重试"),
            k,
            waiting,
            move |s| read_one(s, &bot, channel),
        );
        let detail = s.bot_details.errors.get(&path).map(|error| {
            col()
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .pt(2.0)
                .pb(10.0)
                .child(super::super::field::field_error(k, error))
        });
        (status, retry, detail)
    } else if unlinked_active {
        let status = if has_action_error {
            status_line(tr("连接失败"), Some(Tone::Danger), k)
        } else if form.creating.is_some() {
            status_line(tr("等待创建"), Some(Tone::Iris), k)
        } else {
            status_line(tr("配置中"), None, k)
        };
        let detail = Some(body(s, k, id, channel, data, None));
        (status, el(), detail)
    } else if data.is_none() {
        (
            status_line(tr("加载中"), None, k).role("status"),
            el(),
            None,
        )
    } else {
        let status = status_line(tr("未连接"), None, k);
        let connect_btn = start(s, k, id, channel);
        (status, connect_btn, None)
    };

    let header = row()
        .w_full()
        .min_h(44.0)
        .px(10.0)
        .py(5.0)
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(channel_mark(channel, k))
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(
                    text(channel_label)
                        .font(font(k, 13.0, 500.0).lh(crate::theme::line(k, 18.2)))
                        .color(k.c.text_base)
                        .max_lines(1)
                        .grow(1.0),
                )
                .child(status_el.shrink().min_w(0.0)),
        )
        .child(action_el);
    let header = if let Some((toggle_key, toggle_label, expanded)) = row_toggle {
        crate::view::list_row::states(
            k,
            header
                .key(toggle_key)
                .role("button")
                .label(toggle_label)
                .expanded(expanded)
                .focusable(true)
                .radius(crate::theme::radius::MD),
            false,
        )
        .on_press(move |s: &mut State| {
            let form = s.bot_details.channels.form_mut(channel);
            form.collapsed = !form.collapsed;
        })
    } else {
        header
    };

    col()
        .key(format!("bot-{slug}"))
        .w_full()
        .children(divider.then(|| crate::theme::hairline(k)))
        .child(header)
        .children(expanded_body)
}

fn body(
    s: &State,
    k: &Kit,
    id: &str,
    channel: Channel,
    data: Option<&Value>,
    linked: Option<&Value>,
) -> El {
    let path = resource(id, channel).path();
    let slug = slug(channel);
    let mut section = col().w_full().min_w(0.0).px(10.0).pt(2.0).pb(10.0).gap(8.0);
    let mut has_error = false;
    if let Some(message) = s.bot_details.channels.form(channel).failure.as_ref() {
        section = section.child(super::super::notice::danger(k, message.as_str()));
        has_error = true;
    } else if let Some(message) = error(s, &path, k) {
        section = section.child(message);
        has_error = true;
    }
    if let Some(linked) = linked {
        let disconnect = crate::theme::Button::new(tr("断开"))
            .danger_ghost()
            .control_size(ControlSize::Small)
            .disabled(locked(s))
            .on_press(move |s| {
                if !locked(s) {
                    start_confirm(s, Confirmation::DisconnectChannel(channel));
                }
            })
            .build(k)
            .key(format!("{slug}-disconnect"))
            .self_start();
        if linked["error"].is_null() {
            return pairing(s, k, id, channel, linked, section).child(disconnect);
        }
        if !has_error {
            section = section.child(super::super::notice::danger(k, tr("令牌失效了，重新连接")));
        }
        return section
            .child(setup(s, k, id, channel, data, None))
            .child(disconnect);
    }
    let cancel_path = path;
    let cancel = crate::theme::Button::new(tr("取消"))
        .control_size(ControlSize::Small)
        .variant(rune_kit::ButtonVariant::Ghost)
        .disabled(locked(s))
        .on_press(move |s: &mut State| {
            if !locked(s) {
                *s.bot_details.channels.form_mut(channel) = Form::default();
                s.bot_details.errors.remove(&cancel_path);
            }
        })
        .build(k)
        .key(format!("{slug}-cancel"));
    section.child(setup(s, k, id, channel, data, Some(cancel)))
}

fn pairing(s: &State, k: &Kit, id: &str, channel: Channel, linked: &Value, section: El) -> El {
    let slug = slug(channel);
    let opens = |host, path| {
        linked["open"]
            .as_str()
            .and_then(|link| page(link, host, path))
    };
    let (open, label, how) = match channel {
        Channel::Telegram => return telegram_chat(s, k, id, linked, section),
        Channel::Slack => (
            opens("slack.com", "/app_redirect"),
            "打开 Slack",
            tr("在 Slack 打开这个应用，私信它这串码"),
        ),
        Channel::Discord => (
            opens("discord.com", "/oauth2/authorize"),
            "添加到服务器",
            tr("把机器人加进你的服务器，再私信它这串码"),
        ),
        Channel::Feishu => (
            linked["open"].as_str().and_then(feishu_open_link),
            "打开 Lark/飞书",
            tr("在 Lark/飞书搜索这个机器人，私信它这串码"),
        ),
    };
    let status = col().gap(6.0);
    if linked["paired"] == true {
        // Discord's link adds the bot to a server, which only pairing needs.
        return match (channel, open) {
            (Channel::Slack | Channel::Feishu, Some(open)) => section.child(open_link(
                s,
                k,
                id,
                &format!("{slug}-open-chat"),
                "打开聊天",
                open,
            )),
            _ => section,
        };
    }
    let code = linked["code"]
        .as_str()
        .filter(|code| code.len() == 8 && code.bytes().all(|byte| byte.is_ascii_hexdigit()));
    let Some(code) = code else {
        return section.child(status.child(muted(t("无法读取{0}，请重试。", &[&tr("配对码")]), k)));
    };
    let mut buttons = row().gap(6.0).flex_wrap();
    if let Some(open) = open {
        buttons = buttons.child(open_link(s, k, id, &format!("{slug}-open"), label, open));
    }
    let (bot, copied) = (id.to_owned(), code.to_owned());
    let copy_key = format!("{slug}-copy-code");
    let copy_mark = if s.copied(&copy_key) {
        &crate::view::icons::CHECK
    } else {
        &crate::view::icons::COPY
    };
    let mark_key = copy_key.clone();
    buttons = buttons.child(crate::view::icon_key::icon_key_tx(
        copy_key,
        tr("复制"),
        copy_mark,
        crate::view::panels::KEY,
        k,
        crate::view::icon_key::Look::secondary().disabled(!current(s, id)),
        move |s: &mut State, tx| {
            if current(s, &bot) {
                let _ = tx.copy_secret(copied.clone(), Duration::from_secs(120));
                s.mark_copied(&mark_key);
                tx.wake_after(Duration::from_secs(2));
            }
        },
    ));
    section.child(
        status
            .child(muted(how, k))
            .child(copy(code, k).key(format!("{slug}-code")))
            .child(buttons),
    )
}

/// Telegram pairs by a link its chat opens, and its bot wears the Bot's name and portrait.
fn telegram_chat(s: &State, k: &Kit, id: &str, linked: &Value, mut section: El) -> El {
    let username = linked["username"].as_str().unwrap_or("");
    if linked["paired"] == true && allowed_part(username) {
        section = section.child(open_link(
            s,
            k,
            id,
            "telegram-open-chat",
            "打开聊天",
            format!("https://t.me/{username}"),
        ));
    } else if let Some(link) = linked["link"]
        .as_str()
        .and_then(|link| pairing_link(link, username))
    {
        let copy_link = link.clone();
        let bot = id.to_owned();
        section = section
            .child(copy(tr("配对链接"), k))
            .child(muted(tr("在 Telegram 打开这个链接，点 Start"), k))
            .child(
                row()
                    .gap(6.0)
                    .flex_wrap()
                    .child(open_link(
                        s,
                        k,
                        id,
                        "telegram-open-pairing",
                        "打开 Telegram",
                        link,
                    ))
                    .child({
                        let copy_mark = if s.copied("telegram-copy-pairing") {
                            &crate::view::icons::CHECK
                        } else {
                            &crate::view::icons::COPY
                        };
                        crate::view::icon_key::icon_key_tx(
                            "telegram-copy-pairing",
                            tr("复制"),
                            copy_mark,
                            crate::view::panels::KEY,
                            k,
                            crate::view::icon_key::Look::secondary().disabled(!current(s, id)),
                            move |s: &mut State, tx| {
                                if current(s, &bot) {
                                    let _ =
                                        tx.copy_secret(copy_link.clone(), Duration::from_secs(120));
                                    s.mark_copied("telegram-copy-pairing");
                                    tx.wake_after(Duration::from_secs(2));
                                }
                            },
                        )
                    }),
            );
    } else {
        section = section.child(muted(t("无法读取{0}，请重试。", &[&tr("配对链接")]), k));
    }
    let form = &s.bot_details.channels.telegram;
    if form.photo.is_some() {
        section = section.child(muted(tr("加载中"), k).key("telegram-avatar-rendering"));
    } else if form.photo_failed && form.failure.is_some() {
        section = section.child(
            super::super::compact_off("telegram-retry-avatar", tr("重试"), k, locked(s), |s| {
                if !locked(s) {
                    s.bot_details.channels.telegram.tried_look = None;
                    s.bot_details.channels.telegram.failure = None;
                }
            })
            .self_start(),
        );
    }
    section
}

/// What comes before a link: the window that makes Telegram's bot, or the steps, the page they
/// start on, and the tokens they end with.
fn setup(
    s: &State,
    k: &Kit,
    id: &str,
    channel: Channel,
    data: Option<&Value>,
    cancel: Option<El>,
) -> El {
    let slug = slug(channel);
    let form = s.bot_details.channels.form(channel);
    let telegram = channel == Channel::Telegram;
    let bot = id.to_owned();
    if let Some(link) = &form.creating {
        return col()
            .gap(6.0)
            .child(copy(tr("在 Telegram 里点创建，这里会自动连上"), k))
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .flex_wrap()
                    .children(cancel)
                    .child(open_link(
                        s,
                        k,
                        id,
                        "telegram-open-create",
                        "打开 Telegram",
                        link.clone(),
                    )),
            );
    }
    // Telegram asks for a token only after its own window could not make the bot.
    if !(telegram && form.open) {
        if data.is_none() {
            return row()
                .gap(8.0)
                .center_y()
                .flex_wrap()
                .child(crate::view::loading(k))
                .children(cancel);
        }
        if telegram {
            return row()
                .gap(6.0)
                .center_y()
                .flex_wrap()
                .child(muted(tr("未连接"), k))
                .children(cancel)
                .child(start(s, k, id, channel));
        }
    }
    let mut setup = col().gap(2.5).w_full();
    if telegram {
        setup = setup.child(muted(
            tr("在 Telegram 找 @BotFather 新建机器人，把令牌贴到这里"),
            k,
        ));
    }
    let steps = data.and_then(|data| data["steps"].as_array());
    for (index, step) in steps
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .enumerate()
    {
        setup = setup.child(
            row()
                .gap(8.0)
                .child(muted((index + 1).to_string(), k).min_w(14.0))
                .child(copy(t_server(step), k).grow(1.0).min_w(0.0)),
        );
    }
    let create = data
        .and_then(|data| data["create"].as_str())
        .and_then(|link| match channel {
            Channel::Telegram => None,
            Channel::Slack => Some((page(link, "api.slack.com", "/apps")?, "在 Slack 创建应用")),
            Channel::Discord => Some((
                page(link, "discord.com", "/developers/applications")?,
                "打开 Discord 开发者后台",
            )),
            Channel::Feishu => Some((feishu_create_link(link)?, "在 Lark/飞书创建应用")),
        });
    if let Some((create, label)) = create {
        setup = setup.child(open_link(
            s,
            k,
            id,
            &format!("{slug}-create"),
            label,
            create,
        ));
    }
    setup = setup.child(token(s, k, id, channel, false));
    let token_text = form.token.text.trim();
    let app_token = if has_app_token(channel) {
        setup = setup
            .child(crate::theme::hairline(k))
            .child(token(s, k, id, channel, true));
        form.app_token.text.trim()
    } else {
        ""
    };
    let tokens_valid = valid_channel_tokens(channel, token_text, app_token);
    let typed_any = !token_text.is_empty() || !app_token.is_empty();
    let typed_all = !token_text.is_empty() && (!has_app_token(channel) || !app_token.is_empty());
    let invalid_token = typed_any
        && !tokens_valid
        && (typed_all
            || !has_app_token(channel)
            || (channel == Channel::Slack
                && ((!token_text.is_empty() && !token_text.starts_with("xoxb-"))
                    || (!app_token.is_empty() && !app_token.starts_with("xapp-")))));
    let editing_token = form.token.focused || (has_app_token(channel) && form.app_token.focused);
    if invalid_token && !editing_token && form.failure.is_none() {
        setup = setup.child(super::super::field::field_error(
            k,
            tr(channel.invalid_token_message()),
        ));
    }
    let blocked = locked(s)
        || form.token.preedit().is_some()
        || (has_app_token(channel) && form.app_token.preedit().is_some());
    setup.child(crate::theme::hairline(k)).child(
        row()
            .gap(8.0)
            .center_y()
            .flex_wrap()
            .children(cancel)
            .child(super::super::panels::small_primary(
                k,
                &format!("{slug}-token-connect"),
                "连接",
                blocked,
                move |s| connect(s, &bot, channel),
            )),
    )
}

fn token(s: &State, k: &Kit, id: &str, channel: Channel, app: bool) -> El {
    let form = s.bot_details.channels.form(channel);
    let (edit, label, placeholder) = match (app, channel) {
        (true, Channel::Feishu) => (
            &form.app_token,
            "App Secret".to_owned(),
            "App Secret".to_owned(),
        ),
        (true, Channel::Slack) => (&form.app_token, tr("应用令牌"), "xapp-...".to_owned()),
        (true, _) => {
            let label = tr("应用令牌");
            (&form.app_token, label.clone(), label)
        }
        (false, Channel::Feishu) => (&form.token, "App ID".to_owned(), "cli_...".to_owned()),
        (false, Channel::Telegram) => {
            (&form.token, tr("Telegram 令牌"), "123456:ABC...".to_owned())
        }
        (false, Channel::Slack) => (&form.token, tr("Bot 令牌"), "xoxb-...".to_owned()),
        (false, _) => {
            let label = tr("Bot 令牌");
            (&form.token, label.clone(), label)
        }
    };
    let secure = token_is_secure(channel, app);
    let bot = id.to_owned();
    let field_key = format!(
        "{}-{}",
        slug(channel),
        if app { "app-token" } else { "token" }
    );
    let field_state = super::super::field::state(s, &field_key, edit);
    let mut input = TextInput::new(edit)
        .label(label.clone())
        .placeholder(placeholder)
        .width(None)
        .disabled(locked(s))
        .invalid(field_state.invalid)
        .on_edit(move |s: &mut State| {
            let form = s.bot_details.channels.form_mut(channel);
            let edit = if app {
                &mut form.app_token
            } else {
                &mut form.token
            };
            edit.set_secure(secure);
            edit
        })
        .on_submit(move |s: &mut State, _| connect(s, &bot, channel))
        .plain();
    if secure {
        input = input.secure();
    }
    let well =
        crate::theme::well_state(k, input.build(k), field_state.disabled(locked(s))).key(field_key);
    super::super::field::field(k, label, false, well)
}

pub(super) fn result(s: &mut State, result: &BotResult) {
    let Resource::Channel { bot, channel } = &result.resource else {
        return;
    };
    if !current(s, bot) {
        return;
    }
    let linked = &result.value[slug(*channel)];
    let form = s.bot_details.channels.form_mut(*channel);
    if matches!(result.effect, Effect::TelegramCreating) {
        form.creating = result.value["link"].as_str().and_then(create_link);
        if form.creating.is_none() {
            form.open = true;
            form.fail(t("无法读取{0}，请重试。", &["Telegram"]), false);
        }
    } else if linked.is_object() && linked["error"].is_null() {
        // Also what a read finds once Telegram's window has made the bot.
        form.creating = None;
        form.open = false;
        form.token = if token_is_secure(*channel, false) {
            TextEdit::new("").secure()
        } else {
            TextEdit::new("")
        };
        form.app_token = TextEdit::new("").secure();
    } else if matches!(result.effect, Effect::Updated) {
        *form = Form::default();
    }
}

pub(super) fn failed(s: &mut State, action: &BotAction, failure: &BotError) {
    if let BotAction::Channel {
        bot,
        channel,
        operation,
    } = action
        && current(s, bot)
        && !matches!(operation, ChannelAction::Read)
    {
        let form = s.bot_details.channels.form_mut(*channel);
        form.fail(
            failure.message.clone(),
            matches!(operation, ChannelAction::Sync { .. }),
        );
        if matches!(operation, ChannelAction::Create) {
            form.creating = None;
            form.open = true;
        }
    }
}

/// The render can finish after a bot switch or reconnect; only the matching card may upload it.
pub(super) fn poll_photo(s: &mut State, tx: &mut Tx, foreground: bool) -> bool {
    if !active(s) {
        // Off its page Telegram keeps neither a portrait nor a half-made link.
        let form = &mut s.bot_details.channels.telegram;
        let changed = form.open
            || form.creating.is_some()
            || form.photo.is_some()
            || form.failure.is_some()
            || !form.token.text.is_empty();
        if changed || form.tried_look.is_some() {
            *form = Form::default();
        }
        return changed;
    }
    if !foreground || s.fixture || locked(s) || s.bot_details.confirm.is_some() {
        return false;
    }
    let Some(bot) = s.bot_details.bot.clone() else {
        return false;
    };
    let Some(session) = s.backend_session else {
        return false;
    };
    let Some(snapshot) = s
        .bots
        .iter()
        .find(|item| item["id"] == bot)
        .filter(|item| supported(item))
    else {
        return false;
    };
    let look = telegram_look(snapshot);
    let linked = s
        .panel_cache
        .get(&resource(&bot, Channel::Telegram).path())
        .map(|value| &value["telegram"])
        .filter(|linked| linked.is_object() && linked["error"].is_null());
    if let Some(photo) = s.bot_details.channels.telegram.photo.as_ref() {
        let result = match photo.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => {
                tx.wake_after(Duration::from_millis(50));
                return false;
            }
            Err(mpsc::TryRecvError::Disconnected) => None,
        };
        let photo = s.bot_details.channels.telegram.photo.take().unwrap();
        if photo.session != session || photo.bot != bot || photo.look != look || linked.is_none() {
            return true;
        }
        match result {
            Some(jpeg) => telegram_action(
                s,
                &bot,
                ChannelAction::Sync {
                    look,
                    jpeg: jpeg.into(),
                },
            ),
            None => photo_error(s),
        }
        return true;
    }
    let Some(linked) = linked else {
        return false;
    };
    if linked["look"].as_str() == Some(look.as_str())
        || s.bot_details.channels.telegram.tried_look.as_ref() == Some(&look)
    {
        return false;
    }
    s.bot_details.channels.telegram.tried_look = Some(look.clone());
    let snapshot = snapshot.clone();
    let (send, result) = mpsc::channel();
    match thread::Builder::new()
        .name("telegram-avatar".into())
        .spawn(move || {
            let photo = std::panic::catch_unwind(|| crate::art::telegram_photo(&snapshot))
                .ok()
                .and_then(Result::ok);
            let _ = send.send(photo);
        }) {
        Ok(_) => {
            s.bot_details.channels.telegram.photo = Some(Photo {
                bot,
                session,
                look,
                result,
            });
            tx.wake_after(Duration::from_millis(50));
        }
        Err(_) => photo_error(s),
    }
    true
}

fn photo_error(s: &mut State) {
    let form = &mut s.bot_details.channels.telegram;
    form.fail(t_server("头像和名字没能同步到 Telegram"), true);
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Cx, Env, Runtime};
    use serde_json::json;

    fn state() -> State {
        let mut s = State {
            ready: true,
            fixture: true,
            backend_session: Some(7),
            bots: vec![
                json!({"id":"test-bot","name":"合成 Bot","provider":"codex","avatar_emoji":"🐈","can_change_provider":true}),
            ],
            ..State::default()
        };
        super::super::open(&mut s, "test-bot", 1180.0);
        s.bot_details.tab = Some(Tab::Channels);
        s.panel_cache
            .insert("/bots/test-bot/telegram".into(), json!({"telegram":null}));
        s
    }

    fn details(s: &State, _: &mut Cx<State>) -> El {
        super::super::panel(s, &crate::theme::kit(false))
    }

    fn runtime(s: State) -> Runtime<State> {
        let mut rt = Runtime::new(s, details, (1180.0, 1400.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt
    }

    fn tap(rt: &mut Runtime<State>, key: &str) {
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    }

    fn slack(cached: Value) -> Runtime<State> {
        let mut s = state();
        s.panel_cache.insert("/bots/test-bot/slack".into(), cached);
        runtime(s)
    }

    #[test]
    fn telegram_links_accept_only_the_exact_telegram_creation_and_pairing_routes() {
        assert!(
            create_link("https://t.me/newbot/manager/genmu_fixture_bot?name=Fixture").is_some()
        );
        assert!(pairing_link("https://t.me/fixture_bot?start=code_12", "fixture_bot").is_some());
        for bad in [
            "http://t.me/fixture_bot?start=code",
            "https://t.me.evil.invalid/fixture_bot?start=code",
            "https://user@t.me/fixture_bot?start=code",
            "https://t.me/another_bot?start=code",
            "https://t.me/fixture_bot?start=code&next=bad",
            "https://t.me/fixture_bot?start=code#fragment",
        ] {
            assert!(pairing_link(bad, "fixture_bot").is_none());
        }
        assert!(create_link("https://t.me/fixture_bot?start=code").is_none());
    }

    #[test]
    fn telegram_create_only_opens_a_verified_link_after_the_owner_clicks() {
        let mut rt = runtime(state());
        tap(&mut rt, "telegram-connect");
        assert!(
            matches!(rt.state.actions.as_slice(), [Action::BotOperation(BotAction::Channel {
            bot, channel: Channel::Telegram, operation: ChannelAction::Create
        })] if bot == "test-bot")
        );
        let url = "https://t.me/newbot/manager/genmu_fixture_bot?name=Fixture";
        rt.update(|s, _| {
            s.actions.clear();
            result(
                s,
                &BotResult {
                    resource: resource("test-bot", Channel::Telegram),
                    value: json!({"link":url}),
                    effect: Effect::TelegramCreating,
                    readback: None,
                    refresh_workbench: false,
                },
            );
        });
        rt.frame(0.0);
        assert!(rt.state.actions.is_empty());
        rt.update(|s, _| {
            s.panel_cache.insert(
                "/bots/test-bot/telegram".into(),
                json!({"telegram":{"username":"old_bot","paired":false,"error":"token"}}),
            );
        });
        rt.frame(0.0);
        tap(&mut rt, "telegram-open-create");
        assert!(matches!(rt.state.actions.as_slice(), [Action::OpenUrl(link)] if link == url));
    }

    #[test]
    fn telegram_cancel_folds_an_unfinished_link_back() {
        let mut s = state();
        failed(
            &mut s,
            &BotAction::Channel {
                bot: "test-bot".into(),
                channel: Channel::Telegram,
                operation: ChannelAction::Create,
            },
            &BotError {
                message: "失败".into(),
                mutation_attempted: true,
                readback: None,
            },
        );
        let mut rt = runtime(s);
        assert!(rt.find("telegram-token").is_some());
        tap(&mut rt, "telegram-cancel");
        assert!(rt.find("telegram-token").is_none() && rt.find("telegram-cancel").is_none());
        assert!(rt.find("telegram-connect").is_some());
    }

    #[test]
    fn telegram_token_fallback_clears_the_secret_and_disconnect_requires_confirmation() {
        let mut s = state();
        failed(
            &mut s,
            &BotAction::Channel {
                bot: "test-bot".into(),
                channel: Channel::Telegram,
                operation: ChannelAction::Create,
            },
            &BotError {
                message: "relay fixture failed".into(),
                mutation_attempted: true,
                readback: None,
            },
        );
        s.bot_details.channels.telegram.token = TextEdit::new("123456:synthetic_token").secure();
        let mut rt = runtime(s);
        assert!(
            !rt.elements()
                .iter()
                .any(|item| item.text.as_deref() == Some("123456:synthetic_token"))
        );
        // In the card's column a key keeps its caption's width (it used to span the card).
        let hugs = |rt: &mut Runtime<State>, key: &str| {
            let wide = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"))
                .rect[2];
            assert!(wide < 200.0, "{key} is {wide} wide");
        };
        hugs(&mut rt, "telegram-token-connect");
        tap(&mut rt, "telegram-token-connect");
        assert!(rt.state.bot_details.channels.telegram.token.text.is_empty());
        assert!(
            matches!(rt.state.actions.as_slice(), [Action::BotOperation(BotAction::Channel {
            channel: Channel::Telegram,
            operation: ChannelAction::Connect { token, app_token }, ..
        })] if token == "123456:synthetic_token" && app_token.is_empty())
        );
        rt.update(|s, _| {
            s.actions.clear();
            s.panel_cache.insert(
                "/bots/test-bot/telegram".into(),
                json!({"telegram":{"username":"fixture_bot","paired":true,"error":null}}),
            );
        });
        rt.frame(0.0);
        hugs(&mut rt, "telegram-disconnect");
        hugs(&mut rt, "telegram-open-chat");
        tap(&mut rt, "telegram-disconnect");
        assert!(rt.state.actions.is_empty());
        assert!(matches!(
            rt.state.bot_details.confirm,
            Some(Confirmation::DisconnectChannel(Channel::Telegram))
        ));
        tap(&mut rt, "bot-confirm-accept");
        assert!(
            matches!(rt.state.actions.as_slice(), [Action::BotOperation(BotAction::Channel {
            bot,
            channel: Channel::Telegram,
            operation: ChannelAction::Disconnect {
                intent: Intent::DisconnectChannel { bot: confirmed, channel: Channel::Telegram }
            },
        })] if bot == "test-bot" && confirmed == bot)
        );
    }

    #[test]
    fn telegram_avatar_result_cannot_reach_a_restarted_or_different_bot() {
        let mut s = state();
        s.fixture = false;
        s.panel_cache.insert(
            "/bots/test-bot/telegram".into(),
            json!({"telegram":{"username":"fixture_bot","error":null}}),
        );
        let look = telegram_look(&s.bots[0]);
        for (bot, session) in [("old-bot", 7), ("test-bot", 6), ("test-bot", 7)] {
            let (send, result) = mpsc::channel();
            send.send(Some(vec![0xff, 0xd8, 0xff, 0xd9])).unwrap();
            s.bot_details.channels.telegram.photo = Some(Photo {
                bot: bot.into(),
                session,
                look: look.clone(),
                result,
            });
            if session == 7 && bot == "test-bot" {
                assert!(!poll_photo(&mut s, &mut Tx::default(), false));
                assert!(s.actions.is_empty());
                s.bot_details.confirm = Some(Confirmation::DisconnectChannel(Channel::Telegram));
                assert!(!poll_photo(&mut s, &mut Tx::default(), true));
                assert!(s.actions.is_empty());
                assert!(s.bot_details.channels.telegram.photo.is_some());
                s.bot_details.confirm = None;
            }
            assert!(poll_photo(&mut s, &mut Tx::default(), true));
            if session != 7 || bot != "test-bot" {
                assert!(s.actions.is_empty());
            }
        }
        assert!(
            matches!(s.actions.as_slice(), [Action::Scoped { session:7, action }]
            if matches!(action.as_ref(),Action::BotOperation(BotAction::Channel { bot, channel: Channel::Telegram, operation: ChannelAction::Sync { look: captured, .. } })
                if bot == "test-bot" && captured == &look))
        );
    }

    #[test]
    fn only_a_failed_portrait_offers_to_be_tried_again() {
        let linked = json!({"telegram":{"username":"fixture_bot","paired":true,"error":null}});
        let mut s = state();
        s.panel_cache
            .insert("/bots/test-bot/telegram".into(), linked.clone());
        let action = |operation| BotAction::Channel {
            bot: "test-bot".into(),
            channel: Channel::Telegram,
            operation,
        };
        let error = BotError {
            message: "失败".into(),
            mutation_attempted: true,
            readback: None,
        };
        let sync = ChannelAction::Sync {
            look: "look".into(),
            jpeg: Vec::new().into(),
        };
        failed(&mut s, &action(sync), &error);
        // The next read still finds the link, and leaves the notice up.
        result(
            &mut s,
            &BotResult {
                resource: resource("test-bot", Channel::Telegram),
                value: linked,
                effect: Effect::Read,
                readback: None,
                refresh_workbench: false,
            },
        );
        let mut rt = runtime(s);
        assert!(rt.find("telegram-retry-avatar").is_some());
        let disconnect = ChannelAction::Disconnect {
            intent: Intent::Unconfirmed,
        };
        rt.update(|s, _| failed(s, &action(disconnect), &error));
        rt.frame(0.0);
        assert!(rt.find("telegram-retry-avatar").is_none());
        assert!(rt.state.bot_details.channels.telegram.failure.is_some());
    }

    #[test]
    fn links_open_only_the_page_each_reply_should_name() {
        assert!(
            page(
                "https://slack.com/app_redirect?app=A1&team=T1",
                "slack.com",
                "/app_redirect"
            )
            .is_some()
        );
        for bad in [
            "http://slack.com/app_redirect?app=A1",
            "https://slack.com.evil.invalid/app_redirect",
            "https://user@slack.com/app_redirect",
            "https://slack.com:8443/app_redirect",
            "https://slack.com/app_redirect/more",
            "https://slack.com/app_redirect#fragment",
        ] {
            assert!(page(bad, "slack.com", "/app_redirect").is_none(), "{bad}");
        }
    }

    #[test]
    fn channel_status_keeps_the_account_visible() {
        for (paired, error, status) in [
            (false, Value::Null, "待配对"),
            (true, json!("token"), "令牌失效"),
            (true, Value::Null, "已连接"),
        ] {
            let rt = slack(json!({
                "slack": {"name":"helper", "paired":paired, "error":error, "code":"0a1b2c3d"}
            }));
            let elements = rt.elements();
            let words = tr(status);
            let label = format!("{words}, helper");
            for part in [words.as_str(), "helper"] {
                assert!(elements.iter().any(|e| e.text.as_deref() == Some(part)));
            }
            assert!(
                elements
                    .iter()
                    .any(|e| e.label.as_deref() == Some(label.as_str()))
            );
        }
    }

    #[test]
    fn slack_tokens_go_out_once_and_disconnecting_needs_confirmation() {
        let steps = json!({"slack":null,"create":"https://api.slack.com/apps?new_app=1&manifest_json=%7B%7D","steps":["点「连接」"]});
        let mut rt = slack(steps);
        tap(&mut rt, "slack-connect");
        assert!(rt.find("slack-create").is_some());
        tap(&mut rt, "slack-cancel");
        assert!(rt.find("slack-create").is_none() && rt.find("slack-cancel").is_none());
        tap(&mut rt, "slack-connect");
        rt.update(|s, _| {
            s.bot_details.channels.slack.token =
                TextEdit::new(concat!("xoxb-", "1-synthetic")).secure();
            s.bot_details.channels.slack.app_token = TextEdit::new("xapp-1-synthetic").secure();
        });
        rt.frame(0.0);
        assert!(!rt.elements().iter().any(|item| {
            item.text
                .as_deref()
                .is_some_and(|text| text.contains("synthetic"))
        }));
        tap(&mut rt, "slack-token-connect");
        assert!(rt.state.bot_details.channels.slack.token.text.is_empty());
        assert!(
            matches!(rt.state.actions.as_slice(), [Action::BotOperation(BotAction::Channel {
            channel: Channel::Slack,
            operation: ChannelAction::Connect { token, app_token }, ..
        })] if token == concat!("xoxb-", "1-synthetic") && app_token == "xapp-1-synthetic")
        );
        rt.update(|s, _| {
            s.actions.clear();
            s.panel_cache.insert(
                "/bots/test-bot/slack".into(),
                json!({"slack":{"name":"helper","open":"https://slack.com/app_redirect?app=A1&team=T1","code":"0a1b2c3d","paired":false,"error":null}}),
            );
        });
        rt.frame(0.0);
        assert!(rt.find("slack-code").is_some() && rt.find("slack-open").is_some());
        tap(&mut rt, "slack-disconnect");
        assert!(rt.state.actions.is_empty());
        tap(&mut rt, "bot-confirm-accept");
        assert!(
            matches!(rt.state.actions.as_slice(), [Action::BotOperation(BotAction::Channel {
            bot,
            channel: Channel::Slack,
            operation: ChannelAction::Disconnect {
                intent: Intent::DisconnectChannel { bot: confirmed, channel: Channel::Slack }
            },
        })] if bot == "test-bot" && confirmed == bot)
        );
    }

    #[test]
    fn slack_and_discord_forms_stay_isolated() {
        let slack_expired = json!({
            "slack": {"name":"helper","open":null,"code":null,"paired":true,"error":"token"},
            "create": "https://api.slack.com/apps?new_app=1&manifest_json=%7B%7D",
            "steps": ["点「连接」"],
        });
        let discord_idle = json!({
            "discord": null,
            "create": "https://discord.com/developers/applications",
            "steps": ["点「连接」"],
        });
        let mut rt = slack(slack_expired);
        rt.update(|s, _| {
            s.panel_cache
                .insert("/bots/test-bot/discord".into(), discord_idle);
        });
        rt.frame(0.0);

        let long_slack = format!("xoxb-{}", "1".repeat(55));
        let slack_app = format!("xapp-1-{}", "a".repeat(20));
        rt.update(|s, _| {
            s.bot_details.channels.slack.token = TextEdit::new(&long_slack).secure();
            s.bot_details.channels.slack.app_token = TextEdit::new(&slack_app).secure();
        });
        rt.frame(0.0);

        // Opening Discord must not overwrite Slack's in-progress reconnect tokens.
        tap(&mut rt, "discord-connect");
        assert_eq!(rt.state.bot_details.channels.slack.token.text, long_slack);
        assert_eq!(
            rt.state.bot_details.channels.slack.app_token.text,
            slack_app
        );
        assert!(rt.state.bot_details.channels.discord.token.text.is_empty());

        // Clicking Discord's connect button while only Slack has a token must not submit anything.
        tap(&mut rt, "discord-token-connect");
        assert!(rt.state.actions.is_empty());

        // Typing a valid Discord token submits only Discord and leaves Slack untouched.
        let discord_token = format!("{}.{}.{}", "a".repeat(24), "b".repeat(6), "c".repeat(38));
        rt.update(|s, _| {
            s.bot_details.channels.discord.token = TextEdit::new(&discord_token).secure();
        });
        rt.frame(0.0);
        tap(&mut rt, "discord-token-connect");
        assert_eq!(rt.state.bot_details.channels.slack.token.text, long_slack);
        assert!(rt.state.bot_details.channels.discord.token.text.is_empty());
        assert!(matches!(
            rt.state.actions.as_slice(),
            [Action::BotOperation(BotAction::Channel {
                channel: Channel::Discord,
                operation: ChannelAction::Connect { token, app_token },
                ..
            })] if token == &discord_token && app_token.is_empty()
        ));
    }

    #[test]
    fn disconnecting_expired_channel_clears_stale_reconnect_error() {
        let slack_expired = json!({
            "slack": {"name":"helper","open":null,"code":null,"paired":true,"error":"token"},
            "create": "https://api.slack.com/apps?new_app=1&manifest_json=%7B%7D",
            "steps": ["点「连接」"],
        });
        let discord_idle = json!({
            "discord": null,
            "create": "https://discord.com/developers/applications",
            "steps": ["点「连接」"],
        });
        let mut rt = slack(slack_expired);
        rt.update(|s, _| {
            s.panel_cache
                .insert("/bots/test-bot/discord".into(), discord_idle);
            s.bot_details.channels.discord.open = true;
            s.bot_details.channels.discord.failure = Some("Discord 错误".into());
        });
        rt.frame(0.0);
        assert!(!rt.state.bot_details.channels.slack.open);

        // Reconnect attempt on the expired Slack link fails (open stays false).
        let connect_action = BotAction::Channel {
            bot: "test-bot".into(),
            channel: Channel::Slack,
            operation: ChannelAction::Connect {
                token: "xoxb-1".into(),
                app_token: "xapp-1".into(),
            },
        };
        let connect_error = BotError {
            message: "Slack 没有接受这个令牌".into(),
            mutation_attempted: true,
            readback: None,
        };
        rt.update(|s, _| {
            super::super::apply_error(s, &connect_action, &connect_error);
        });
        rt.frame(0.0);
        assert_eq!(
            rt.state.bot_details.channels.slack.failure.as_deref(),
            Some("Slack 没有接受这个令牌")
        );

        // Disconnecting succeeds: Slack's stale failure clears and returns to idle,
        // while Discord's independent state stays intact.
        let disconnected = json!({
            "slack": null,
            "create": "https://api.slack.com/apps?new_app=1&manifest_json=%7B%7D",
            "steps": ["点「连接」"],
        });
        let disconnect_result = BotResult {
            resource: Resource::Channel {
                bot: "test-bot".into(),
                channel: Channel::Slack,
            },
            value: disconnected.clone(),
            effect: Effect::Updated,
            readback: None,
            refresh_workbench: false,
        };
        rt.update(|s, _| {
            s.panel_cache
                .insert("/bots/test-bot/slack".into(), disconnected);
            super::super::apply_result(s, &disconnect_result);
        });
        rt.frame(0.0);
        assert!(rt.state.bot_details.channels.slack.failure.is_none());
        assert!(!rt.state.bot_details.channels.slack.open);
        assert!(rt.find("slack-connect").is_some());
        assert!(!rt.elements().iter().any(|item| {
            item.text
                .as_deref()
                .is_some_and(|text| text.contains("Slack 没有接受这个令牌"))
        }));
        assert!(rt.state.bot_details.channels.discord.open);
        assert_eq!(
            rt.state.bot_details.channels.discord.failure.as_deref(),
            Some("Discord 错误")
        );
    }

    #[test]
    fn feishu_links_accept_only_feishu_and_lark_routes() {
        assert!(feishu_create_link("https://open.feishu.cn/app").is_some());
        assert!(feishu_create_link("https://open.feishu.cn/app?lang=zh-CN").is_some());
        assert!(feishu_create_link("https://open.larksuite.com/app").is_some());
        for bad in [
            "http://open.feishu.cn/app",
            "https://open.feishu.cn.evil.invalid/app",
            "https://open.feishu.cn/app/other",
            "https://open.feishu.cn/app#frag",
        ] {
            assert!(feishu_create_link(bad).is_none(), "{bad}");
        }
        assert!(
            feishu_open_link("https://applink.feishu.cn/client/bot/open?appId=cli_123").is_some()
        );
        assert!(
            feishu_open_link("https://applink.larksuite.com/client/chat/open?openId=ou_123")
                .is_some()
        );
        for bad in [
            "http://applink.feishu.cn/client/bot/open",
            "https://applink.feishu.cn.evil.invalid/client/bot/open",
            "https://applink.feishu.cn/client/bot/open#frag",
        ] {
            assert!(feishu_open_link(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn feishu_channel_mark_uses_bundled_brand_image_instead_of_letter_fallback() {
        use crate::view::panels::connections::brands;

        assert!(brands::glyph("feishu").is_none());
        assert!(brands::has_mark("feishu"));
        assert!(brands::has_mark("slack"));
        assert!(brands::has_mark("discord"));
        assert!(!brands::has_mark("telegram"));

        fn mark_view(_: &State, _: &mut Cx<State>) -> El {
            let mark = channel_mark(Channel::Feishu, &crate::theme::kit(false)).key("feishu-mark");
            col().child(mark)
        }
        let mut rt = Runtime::new(
            State::default(),
            mark_view,
            (100.0, 100.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("feishu-mark").is_some());
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(texts.is_empty(), "{texts:?}");
    }
}
