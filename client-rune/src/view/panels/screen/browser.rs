//! Virtual browser chrome toolbar & live interactive view, shared between the docked
//! `chat_side` Browser tab and the full-screen `screen::PAGE` CardWindow.
use super::super::{beside_chat, tr};
use super::{Ask, TOUCH, ask, can_input, failure, is_virtual, picture, typing};
use crate::model::State;
use crate::view::{icon_key, icons};
use rune::{El, col, el, icon, row, text};
use rune_kit::{Kit, TextInput};
use serde_json::{Value, json};

#[derive(Clone, Debug, Default)]
pub(crate) struct BrowserState {
    pub(crate) surface_id: String,
    pub(crate) url: String,
    pub(crate) title: String,
    pub(crate) held: bool,
    pub(crate) can_go_back: bool,
    pub(crate) can_go_forward: bool,
    pub(crate) active: bool,
    pub(crate) url_draft: rune::TextEdit,
    pub(crate) navigating: bool,
}

impl BrowserState {
    pub(crate) fn reset_url_draft(&mut self) {
        self.url_draft = rune::TextEdit::new(&self.url);
        self.url_draft.focused = false;
    }

    /// Updates browser state from `chat["virtual_browser"]`, `POST /screen`, `POST /browser`,
    /// or a virtual entry from `GET /computers`.
    pub(crate) fn apply_meta(&mut self, value: &Value) {
        if let Some(id) = value["surface_id"]
            .as_str()
            .or_else(|| value["id"].as_str().filter(|id| is_virtual(id)))
            && !id.is_empty()
        {
            self.surface_id = id.to_owned();
        }
        if let Some(active) = value["active"].as_bool() {
            self.active = active;
        } else if value["os"] == "virtual" {
            self.active = true;
        }
        if let Some(url) = value["url"].as_str() {
            let changed = self.url != url;
            self.url = url.to_owned();
            if !self.url_draft.focused && (changed || self.url_draft.text.is_empty()) {
                self.url_draft = rune::TextEdit::new(url);
            }
        }
        if let Some(title) = value["title"].as_str() {
            self.title = title.to_owned();
        }
        let was_held = self.held;
        if let Some(held) = value["held"]
            .as_bool()
            .or_else(|| value["control"].as_str().map(|c| c == "human"))
        {
            self.held = held;
        }
        if (was_held && !self.held) || (!self.held && self.url_draft.focused) {
            self.reset_url_draft();
        }
        if let Some(back) = value["can_go_back"].as_bool() {
            self.can_go_back = back;
        }
        if let Some(forward) = value["can_go_forward"].as_bool() {
            self.can_go_forward = forward;
        }
    }
}

/// Normalizes a user-typed address bar string, auto-prepending `https://` when scheme is omitted.
pub(crate) fn normalize_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.eq_ignore_ascii_case("about:blank") {
        Some("about:blank".to_owned())
    } else if trimmed.contains("://") {
        Some(trimmed.to_owned())
    } else {
        Some(format!("https://{trimmed}"))
    }
}

/// Extracts a concise host label from a URL for compact pills.
pub(crate) fn display_host(url: &str) -> &str {
    let trimmed = url.trim();
    let without_scheme = if let Some(sep) = trimmed.find("://")
        && trimmed[..sep]
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic())
        && trimmed[..sep]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        &trimmed[sep + 3..]
    } else {
        trimmed
    };
    let authority = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(without_scheme);
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if host_port.starts_with('[') {
        host_port
            .find(']')
            .map(|end| &host_port[..=end])
            .unwrap_or(host_port)
    } else if let Some((h, port)) = host_port.rsplit_once(':')
        && !h.is_empty()
        && port.bytes().all(|b| b.is_ascii_digit())
    {
        h
    } else {
        host_port
    };
    if host.len() > 4
        && host
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("www."))
    {
        &host[4..]
    } else {
        host
    }
}

pub(super) fn submit_url(s: &mut State) {
    if !s.ready
        || !s.screen.browser.held
        || s.screen.control.is_some()
        || s.screen.browser.navigating
    {
        return;
    }
    let Some(url) = normalize_url(&s.screen.browser.url_draft.text) else {
        return;
    };
    s.screen.browser.url_draft = rune::TextEdit::new(&url);
    if ask(s, Ask::Browser(json!({"action": "navigate", "url": url}))) {
        s.screen.browser.navigating = true;
    }
}

pub(super) fn nav_action(s: &mut State, action: &'static str) {
    if !s.ready || s.screen.browser.navigating {
        return;
    }
    if action != "close" && (!s.screen.browser.held || s.screen.control.is_some()) {
        return;
    }
    if ask(s, Ask::Browser(json!({"action": action}))) {
        s.screen.browser.navigating = true;
        // An address still being typed in would not follow the page.
        s.screen.browser.url_draft.focused = false;
    }
}

fn nav_key(
    k: &Kit,
    key: &'static str,
    label: String,
    glyph: &'static rune::Icon,
    disabled: bool,
    press: impl Fn(&mut State) + 'static,
) -> El {
    let look = icon_key::Look::default().disabled(disabled);
    icon_key::icon_key(key, label.clone(), glyph, 28.0, k, look, press).help(label)
}

fn chrome_bar(s: &State, k: &Kit, docked: bool) -> El {
    let held = s.screen.browser.held;
    let control_busy = s.screen.control.is_some();
    let navigating = s.screen.browser.navigating;
    let can_nav = s.ready && held && !control_busy && !navigating;

    let address = if held {
        crate::theme::well(
            k,
            TextInput::new(&s.screen.browser.url_draft)
                .label(tr("网址"))
                .placeholder(tr("输入网址并回车…"))
                .width(None)
                .on_edit(|s: &mut State| {
                    s.screen.keyboard.focused = false;
                    &mut s.screen.browser.url_draft
                })
                .on_submit(|s: &mut State, _| submit_url(s))
                .plain()
                .build(k),
            s.screen.browser.url_draft.focused,
        )
        .key("virtual-browser-url")
        .grow(1.0)
        .min_w(120.0)
    } else {
        let shown_url = if !s.screen.browser.url.is_empty() {
            s.screen.browser.url.clone()
        } else if !s.screen.browser.title.is_empty() {
            s.screen.browser.title.clone()
        } else {
            tr("虚拟浏览器")
        };
        row()
            .key("virtual-browser-url-readonly")
            .h(28.0)
            .px(8.0)
            .gap(6.0)
            .center_y()
            .grow(1.0)
            .min_w(120.0)
            .radius(crate::theme::radius::SM)
            .fill(crate::theme::tint(k))
            .border(1.0, crate::theme::separator(k))
            .child(
                icon(&icons::GLOBE, 14.0)
                    .color(k.c.text_muted)
                    .a11y_hidden(),
            )
            .child(
                text(shown_url)
                    .font(crate::theme::font(k, 12.0, 400.0))
                    .color(k.c.text_weak)
                    .max_lines(1)
                    .min_w(0.0)
                    .grow(1.0)
                    .truncate(),
            )
    };

    let takeover = if held {
        beside_chat(
            s,
            k,
            rune_kit::ButtonVariant::Submit,
            "virtual-browser-takeover",
            "交还给 Bot",
            !s.ready || control_busy,
            |s| {
                ask(s, Ask::Control(false));
            },
        )
    } else {
        beside_chat(
            s,
            k,
            rune_kit::ButtonVariant::Neutral,
            "virtual-browser-takeover",
            "接管操作",
            !s.ready || control_busy,
            |s| {
                ask(s, Ask::Control(true));
            },
        )
    };

    let mut bar = row()
        .key("virtual-browser-bar")
        .w_full()
        .min_h(36.0)
        .gap(4.0)
        .center_y()
        .flex_wrap()
        .child(nav_key(
            k,
            "virtual-browser-back",
            tr(if held {
                "后退"
            } else {
                "后退（接管操作后可用）"
            }),
            &icons::ARROW_LEFT,
            !can_nav || !s.screen.browser.can_go_back,
            |s| nav_action(s, "back"),
        ))
        .child(nav_key(
            k,
            "virtual-browser-forward",
            tr(if held {
                "前进"
            } else {
                "前进（接管操作后可用）"
            }),
            &icons::ARROW_RIGHT,
            !can_nav || !s.screen.browser.can_go_forward,
            |s| nav_action(s, "forward"),
        ))
        .child(nav_key(
            k,
            "virtual-browser-reload",
            tr(if held {
                "刷新"
            } else {
                "刷新（接管操作后可用）"
            }),
            &icons::REFRESH,
            !can_nav,
            |s| nav_action(s, "reload"),
        ))
        .child(address)
        .child(takeover);

    if docked {
        bar = bar.child(nav_key(
            k,
            "virtual-browser-popout",
            tr("放大窗口"),
            &icons::MAXIMIZE2,
            !s.ready,
            super::popout_virtual_browser,
        ));
    }

    let close_session = if docked {
        nav_key(
            k,
            "virtual-browser-close",
            tr("关闭虚拟浏览器会话"),
            &icons::SQUARE,
            !s.ready || navigating,
            |s| nav_action(s, "close"),
        )
    } else {
        beside_chat(
            s,
            k,
            rune_kit::ButtonVariant::Neutral,
            "virtual-browser-close",
            "结束会话",
            !s.ready || navigating,
            |s| nav_action(s, "close"),
        )
        .help(tr("关闭虚拟浏览器会话"))
    };
    bar.child(close_session)
}

fn watch_hint(k: &Kit) -> El {
    let dot_color = crate::theme::status(k.dark, crate::theme::Kind::Success).fill;
    row()
        .key("virtual-browser-watch-hint")
        .role("status")
        .w_full()
        .min_h(28.0)
        .px(10.0)
        .py(4.0)
        .gap(6.0)
        .center_y()
        .radius(crate::theme::radius::SM)
        .fill(crate::theme::tint(k))
        .border(1.0, crate::theme::separator(k))
        .child(
            el().size(6.0, 6.0)
                .radius(crate::theme::radius::PILL)
                .fill(dot_color)
                .a11y_hidden(),
        )
        .child(
            text(tr(
                "Bot 正在操作虚拟浏览器 · 点「接管操作」可手动登录或处理验证",
            ))
            .font(crate::theme::font(k, 12.0, 400.0))
            .color(k.c.text_weak)
            .min_w(0.0)
            .grow(1.0)
            .wrap(),
        )
}

/// Renders the virtual browser chrome toolbar + live interactive canvas.
pub(super) fn view(s: &State, k: &Kit, docked: bool) -> El {
    let mut body = col()
        .key(if docked {
            "chat-side-browser-body"
        } else {
            "screen-virtual-browser"
        })
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .gap(8.0)
        .child(chrome_bar(s, k, docked));

    if let Some(failed) = &s.screen.failed {
        body = body.child(failure(s, k, failed));
    }
    if !s.screen.browser.held && s.screen.failed.is_none() {
        body = body.child(watch_hint(k));
    }
    let interactive = can_input(s);
    body = body.child(picture(s, k, interactive));
    if interactive && TOUCH {
        body = body.child(typing(s, k));
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_host_handles_userinfo_ipv6_ports_and_case_insensitivity() {
        assert_eq!(
            display_host("https://accounts.google.com@evil.com/login"),
            "evil.com"
        );
        assert_eq!(
            display_host("https://user:p@ss@WWW.Evil.com:8443/path?a=@b#c"),
            "Evil.com"
        );
        assert_eq!(
            display_host("HTTPS://WWW.Example.COM/dashboard"),
            "Example.COM"
        );
        assert_eq!(display_host("Http://www.example.com:80/"), "example.com");
        assert_eq!(display_host("https://[::1]:8080/test"), "[::1]");
        assert_eq!(
            display_host("https://user@[2001:db8::1]:443/path"),
            "[2001:db8::1]"
        );
        assert_eq!(display_host("http://[2001:db8::1]/"), "[2001:db8::1]");
        assert_eq!(display_host("about:blank"), "about:blank");
    }

    #[test]
    fn normalize_url_preserves_about_blank_and_prepends_https() {
        assert_eq!(normalize_url("about:blank").as_deref(), Some("about:blank"));
        assert_eq!(
            normalize_url("  ABOUT:BLANK ").as_deref(),
            Some("about:blank")
        );
        assert_eq!(normalize_url("docs.rs").as_deref(), Some("https://docs.rs"));
        assert_eq!(
            normalize_url("http://localhost:3000").as_deref(),
            Some("http://localhost:3000")
        );
        assert_eq!(normalize_url("   "), None);
    }

    #[test]
    fn apply_meta_clears_focused_url_draft_when_held_becomes_false() {
        let mut browser = BrowserState {
            surface_id: "virtual:bot-1".into(),
            url: "https://old.example".into(),
            held: true,
            url_draft: rune::TextEdit::new("https://typing.example"),
            ..BrowserState::default()
        };
        browser.url_draft.focused = true;

        browser.apply_meta(&json!({
            "url": "https://bot-navigated.example",
            "held": false,
        }));

        assert!(!browser.held);
        assert!(!browser.url_draft.focused);
        assert_eq!(browser.url, "https://bot-navigated.example");
        assert_eq!(browser.url_draft.text, "https://bot-navigated.example");
    }
}
