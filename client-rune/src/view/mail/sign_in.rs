//! Mailbox provider selection, sign-in forms, and Microsoft OAuth polling UI.
use super::*;

fn cancel_relogin(s: &mut State) {
    if let Some(b) = s.mail.mailbox_mut() {
        b.relogin = false;
    }
    s.mail.login = LoginForm::default();
    s.mail.microsoft = None;
}

pub(super) fn begin_relogin(s: &mut State) {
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

/// The provider's mark: the brand's own for the four it has, the mail glyph for the rest.
pub(super) fn logo(provider: &str, k: &Kit) -> El {
    if matches!(provider, "gmail" | "icloud" | "qq" | "aliyun") {
        crate::view::panels::connections::brand_mark_sized(provider, 16.0, k)
    } else {
        rune::icon(&crate::view::panels::icons::MAIL, 16.0)
            .color(k.c.icon_base)
            .a11y_hidden()
    }
}

/// The provider an address's domain belongs to, for its mark and sign-in form.
pub(super) fn provider_of(address: &str, pop: bool) -> &'static str {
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

/// A sign-in at Microsoft is out in the browser: whose it is, and the two things left to do here.
pub(super) fn microsoft_wait(s: &View<'_>, wait: &MicrosoftWait, k: &Kit) -> El {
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
            .child(crate::view::parts::spinner(k, 14.0)),
        )
        .child(
            row()
                .gap(6.0)
                .flex_wrap()
                // The server is not told: a sign-in nobody finishes expires there by itself.
                .child(crate::view::panels::beside_chat(
                    s,
                    k,
                    ButtonVariant::Ghost,
                    "mail-microsoft-cancel",
                    "取消",
                    false,
                    s.action(|s| {
                        s.mail.microsoft = None;
                    }),
                ))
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
                )),
        )
}

fn relogin_cancel(s: &View<'_>, k: &Kit, blocked: bool) -> Option<El> {
    (s.mail.mailbox().is_some_and(|b| b.relogin) && s.mail.microsoft.is_none()).then(|| {
        crate::theme::Button::new(tr("取消"))
            .control_size(ControlSize::Small)
            .variant(ButtonVariant::Ghost)
            .disabled(blocked)
            .on_press(s.action(cancel_relogin))
            .build_beside_chat(s, k)
            .key("mail-relogin-cancel")
    })
}

pub(super) fn sign_in(s: &View<'_>, k: &Kit) -> El {
    if let Some(wait) = &s.mail.microsoft {
        return microsoft_wait(s, wait, k);
    }
    let f = &s.mail.login;
    let blocked = s.mail.busy || !s.ready || s.mail.session.is_none();
    if f.provider.is_empty() {
        let rows = PROVIDERS
            .iter()
            // Microsoft sends the owner back to this app's own listener, which a phone lacks.
            .filter(|p| !(crate::view::quota::PHONE && p.id == "outlook"))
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
                    list_line(k, 32.0, Some(logo(id, k)), row_title(tr(p.name), k, false))
                };
                let line = base
                    .child(
                        rune::icon(&crate::view::icons::CHEVRON_RIGHT, 14.0)
                            .color(k.c.icon_base)
                            .a11y_hidden(),
                    )
                    .key(format!("mail-provider-{id}"))
                    .role("button")
                    .label(tr(p.name))
                    .focusable(!blocked)
                    .disabled(blocked)
                    .radius(crate::theme::radius::XS);
                if blocked {
                    line.opacity(0.45)
                } else {
                    line.focus_halo(k, crate::theme::radius::XS)
                        .on_press(s.action(move |s: &mut State| {
                            s.mail.login.provider = id.into();
                            s.mail.login.gmail_password = false;
                            s.mail.login.clear_secret();
                        }))
                }
            })
            .collect();
        let list = crate::view::divided(k, rows).key("mail-providers");
        return if let Some(cancel) = relogin_cancel(s, k, blocked) {
            col()
                .w_full()
                .gap(8.0)
                .child(list)
                .child(row().w_full().child(cancel))
        } else {
            list
        };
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
                s.mail.login.gmail_password = false;
                s.mail.login.clear_secret();
            },
        )),
    ];
    let google_linked = p.id == "gmail"
        && s.mail
            .mailbox()
            .and_then(|b| b.status.as_ref())
            .is_some_and(|st| st.google);
    if google_linked && !f.gmail_password {
        rows.push(
            col()
                .w_full()
                .gap(6.0)
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .flex_wrap()
                        .children(relogin_cancel(s, k, blocked))
                        .child(
                            primary(
                                s,
                                "mail-google",
                                "用已连接的 Google 账号",
                                None,
                                blocked,
                                k,
                                |s| invoke(s, MailAction::Google),
                            )
                            .default_button(),
                        ),
                )
                .child(row().child(text_link(
                    s,
                    "mail-gmail-app-password",
                    tr("应用专用密码"),
                    blocked,
                    k,
                    |s, _| {
                        s.mail.login.gmail_password = true;
                    },
                ))),
        );
        return crate::view::divided(k, rows).gap(3.5);
    }
    let custom = p.incoming.is_empty();
    let outlook = p.id == "outlook";
    let submit_action = move |s: &mut State| {
        if s.mail.owner_busy() || !s.ready || s.mail.session.is_none() {
            return;
        }
        if outlook {
            if crate::view::quota::PHONE {
                return;
            }
            if !s.mail.login.address.text.contains('@') {
                ask_for_address(s);
                return;
            }
            let address = s.mail.login.address.text.trim().to_owned();
            invoke(s, |scope| MailAction::Microsoft { scope, address });
            return;
        }
        use crate::view::field::ask_for;
        let f = &s.mail.login;
        if !f.address.text.contains('@') {
            return ask_for_address(s);
        }
        if f.password.text.is_empty() {
            return ask_for(s, "mail-login-password", |s| &mut s.mail.login.password);
        }
        if custom && f.incoming.text.trim().is_empty() {
            return ask_for(s, "mail-login-incoming", |s| &mut s.mail.login.incoming);
        }
        if custom && f.outgoing.text.trim().is_empty() {
            return ask_for(s, "mail-login-outgoing", |s| &mut s.mail.login.outgoing);
        }
        let attempt = s.mail.login.build_attempt();
        match (attempt, s.mail.scope()) {
            (Ok(attempt), Some(scope)) => s.mail.enqueue(MailAction::Login { scope, attempt }),
            (Err(error), _) => s.mail.error = Some(error),
            _ => s.mail.error = Some(tr("后台未连接。")),
        }
    };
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
            .on_submit(s.tx(move |s: &mut State, tx| {
                if !tx.key_repeat() {
                    submit_action(s);
                }
            }))
            .plain();
        if secure {
            field = field.secure();
        }
        if let Some(placeholder) = placeholder {
            field = field.placeholder(placeholder);
        }
        crate::theme::well_state(k, field.build(k), crate::view::field::state(s, key, edit))
            .key(key.to_owned())
    };
    rows.push(crate::view::field::field(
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
    if outlook {
        rows.push(
            row()
                .w_full()
                .gap(8.0)
                .flex_wrap()
                .children(relogin_cancel(s, k, blocked))
                .child(
                    primary(
                        s,
                        "mail-microsoft",
                        "用 Microsoft 账号登录",
                        None,
                        blocked || crate::view::quota::PHONE,
                        k,
                        submit_action,
                    )
                    .default_button(),
                ),
        );
        return crate::view::divided(k, rows).gap(3.5);
    }
    let mut secret = col().w_full().gap(4.0).child(crate::view::field::field(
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
    if google_linked {
        secret = secret.child(row().child(text_link(
            s,
            "mail-gmail-use-google",
            tr("用已连接的 Google 账号"),
            blocked,
            k,
            |s, _| {
                s.mail.login.gmail_password = false;
                s.mail.login.clear_secret();
            },
        )));
    }
    rows.push(secret);
    if custom {
        rows.push(crate::view::field::field(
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
        rows.push(crate::view::field::field(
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
        rows.push(crate::view::field::field(
            k,
            tr("用户名"),
            true,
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
    rows.push(
        row()
            .w_full()
            .gap(8.0)
            .flex_wrap()
            .children(relogin_cancel(s, k, blocked))
            .child(
                primary(
                    s,
                    "mail-login-submit",
                    "登录邮箱",
                    None,
                    blocked,
                    k,
                    submit_action,
                )
                .default_button(),
            ),
    );
    crate::view::divided(k, rows).gap(3.5)
}

fn ask_for_address(s: &mut State) {
    crate::view::field::ask_for(s, "mail-login-address", |s| &mut s.mail.login.address);
}
