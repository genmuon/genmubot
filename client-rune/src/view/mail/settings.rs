//! Mailbox settings panel, folder role configuration, and assistant grants.
use super::*;

pub(super) fn close_settings_account(s: &mut State) {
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

pub(super) fn settings_body(s: &View<'_>, k: &Kit) -> El {
    let blocked = s.mail.busy || !s.ready || s.mail.session.is_none();
    let add = crate::view::link_button(
        k,
        "mail-settings-add",
        &tr("添加邮箱"),
        &crate::view::icons::PLUS,
        |s| {
            close_settings_account(s);
            s.mail.enqueue(MailAction::CreateMailbox { settings: true });
        },
    );
    let mut body =
        col()
            .key("mail-settings-page")
            .w_full()
            .gap(5.0)
            .child(crate::view::panels::heading_with(
                k,
                "账号",
                Some(if blocked {
                    add.disabled(true).focusable(false).opacity(0.45)
                } else {
                    add
                }),
            ));
    if let Some(error) = &s.mail.error {
        let mut alert = row().w_full().center_y().gap(8.0).child(
            crate::view::notice::danger(k, error.as_str())
                .grow(1.0)
                .w(0.0),
        );
        if s.mail.current.is_some() {
            alert = alert.child(btn(s, "mail-settings-retry", "刷新", blocked, k, |s| {
                s.mail.refresh();
            }));
        }
        body = body.child(alert);
    }
    if let Some(notice) = &s.mail.notice {
        body = body.child(
            crate::view::notice::success(k, genmubot_client_core::i18n::t_server(notice))
                .key("mail-settings-notice"),
        );
    }
    let mut has_accounts = false;
    for island in s.islands.iter().filter(|island| island["kind"] == "mail") {
        let Some(id) = island["id"].as_str() else {
            continue;
        };
        has_accounts = true;
        let title = crate::view::connector_widget::name(island).unwrap_or_else(|| tr("邮箱"));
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
                    if let Some(b) = s.mail.mailbox_mut() {
                        b.relogin = false;
                    }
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
            .child(crate::view::menu_chevron(expanded, 14.0).color(k.c.icon_base));
        let mut account = group(k).child(heading);
        if expanded {
            account = account.child(crate::theme::hairline(k));
            account = if let Some(b) = s.mail.mailbox().filter(|b| b.status.is_some()) {
                if address.is_none() || b.relogin {
                    account = account
                        .child(crate::view::field::field(
                            k,
                            tr("邮箱挂件名"),
                            false,
                            copy(name, k),
                        ))
                        .child(sign_in(s, k));
                    if b.relogin && s.mail.microsoft.is_none() {
                        account = account.child(
                            row().w_full().justify_end().child(
                                crate::theme::Button::new(tr("取消"))
                                    .control_size(ControlSize::Small)
                                    .variant(ButtonVariant::Ghost)
                                    .disabled(blocked)
                                    .on_press(s.action(cancel_relogin))
                                    .build_beside_chat(s, k)
                                    .key("mail-relogin-cancel"),
                            ),
                        );
                    }
                    account
                } else {
                    account.child(settings(s, k))
                }
            } else if s.mail.error.is_none() {
                account.child(crate::view::loading(k))
            } else {
                account
            };
        }
        body = body.child(account);
    }
    if has_accounts {
        body
    } else {
        body.child(crate::view::empty_state(
            s,
            k,
            &crate::view::panels::icons::MAIL,
            &tr("还没有邮箱"),
            true,
        ))
    }
}

pub(super) fn settings(s: &View<'_>, k: &Kit) -> El {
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
        .and_then(crate::view::connector_widget::name)
    {
        rows.push(crate::view::field::field(
            k,
            tr("邮箱挂件名"),
            false,
            copy(name, k),
        ));
    }
    // Each under its name: two empty boxes say nothing of what goes in them.
    rows.push(crate::view::field::field(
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
                .on_submit(s.tx(|s: &mut State, _| save_mail_profile_or_settings(s)))
                .plain()
                .build(k),
            b.name.focused,
        )
        .key("mail-sender-name"),
    ));
    rows.push(crate::view::field::field(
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
    let dirty = if s.mail.settings_page {
        !mail_profile_changes(b).is_empty()
    } else {
        !mail_settings_changes(b).is_empty()
    };
    rows.push(row().w_full().justify_end().child(btn(
        s,
        "mail-save-settings",
        "保存",
        blocked || !dirty,
        k,
        save_mail_profile_or_settings,
    )));
    if !b.pop() {
        let mut roles = row().gap(5.0).flex_wrap().justify_end();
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
                        let next = if let Some(b) = s.mail.mailbox_mut() {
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
                            Some(b.setting_roles.clone())
                        } else {
                            None
                        };
                        if s.mail.settings_page
                            && let Some(roles) = next
                        {
                            patch_mail_setting(s, "folders", json!(roles));
                        }
                    }))
                    .build(k)
                    .key(key),
            );
        }
        rows.push(
            row()
                .w_full()
                .min_h(32.0)
                .gap(12.0)
                .center_y()
                .flex_wrap()
                .child(crate::view::panels::general::label("挂件里显示", k).grow(1.0))
                .child(roles),
        );
        rows.push(
            crate::theme::Toggle::new(b.unread_only)
                .label(tr("只显示未读"))
                .disabled(blocked)
                .on_toggle(s.action(|s: &mut State| {
                    let next = s.mail.mailbox_mut().map(|b| {
                        b.unread_only = !b.unread_only;
                        b.unread_only
                    });
                    if s.mail.settings_page
                        && let Some(unread_only) = next
                    {
                        patch_mail_setting(s, "unread_only", json!(unread_only));
                    }
                }))
                .build(k)
                .key("mail-unread-only"),
        );
    }
    rows.push(mailbox_grants(s, k, blocked));
    rows.push(
        row()
            .w_full()
            .pt(2.0)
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
            .child(
                crate::theme::Button::new(tr("退出登录"))
                    .control_size(ControlSize::Small)
                    .danger_ghost()
                    .disabled(blocked)
                    .on_press(s.action(|s| {
                        if let Some(scope) = s.mail.scope() {
                            s.mail.confirmation = Some(Confirmation::Logout(scope));
                        }
                    }))
                    .build_beside_chat(s, k)
                    .key("mail-logout"),
            ),
    );
    crate::view::divided(k, rows).gap(3.5)
}

fn mail_profile_changes(b: &Mailbox) -> serde_json::Map<String, serde_json::Value> {
    let mut settings = serde_json::Map::new();
    let Some(previous) = b.status.as_ref() else {
        return settings;
    };
    let trimmed = b.name.text.trim();
    if trimmed != previous.name.as_str() {
        settings.insert("name".into(), json!(trimmed));
    }
    if b.signature.text != previous.signature {
        settings.insert("signature".into(), json!(b.signature.text));
    }
    settings
}

pub(super) fn mail_settings_changes(b: &Mailbox) -> serde_json::Map<String, serde_json::Value> {
    let mut settings = mail_profile_changes(b);
    let Some(previous) = b.status.as_ref() else {
        return settings;
    };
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

fn patch_mail_setting(s: &mut State, key: &str, value: serde_json::Value) {
    if s.mail.owner_busy() || !s.ready || s.mail.session.is_none() {
        return;
    }
    let mut settings = serde_json::Map::new();
    settings.insert(key.into(), value);
    invoke(s, |scope| MailAction::Settings {
        scope,
        settings: serde_json::Value::Object(settings),
    });
}

fn save_mail_profile_or_settings(s: &mut State) {
    if s.mail.owner_busy() || !s.ready || s.mail.session.is_none() {
        return;
    }
    let Some(b) = s.mail.mailbox() else { return };
    let settings = if s.mail.settings_page {
        mail_profile_changes(b)
    } else {
        mail_settings_changes(b)
    };
    if !settings.is_empty() {
        invoke(s, |scope| MailAction::Settings {
            scope,
            settings: serde_json::Value::Object(settings),
        });
    }
}

/// Who may use the mailbox: folded away, and open, a table with a switch for every Bot.
pub(super) fn mailbox_grants(s: &View<'_>, k: &Kit, blocked: bool) -> El {
    let open = s.mail.grants_open;
    let table = col().w_full().child(
        crate::view::disclosure_head(k, "mail-grants", tr("允许哪些 Bot 使用这个邮箱"), open)
            .px(0.0)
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
    let rows: Vec<El> = s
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
    let has_rows = !rows.is_empty();
    table
        .children(allowed.is_none().then(|| {
            el().py(8.0)
                .child(note(tr("请更新主服务器后查看和修改邮箱的 Bot 授权。"), k))
        }))
        .children(has_rows.then(|| crate::theme::hairline(k)))
        .children(has_rows.then(|| crate::view::divided(k, rows).pl(10.0)))
}
