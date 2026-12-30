//! A selection belongs to a single Bot and source. Never infer permission from a
//! connected application, or from an old response for another Bot.
use super::*;
use crate::view::list_row::identity;

pub(super) fn admin(bot: &Value) -> bool {
    bot["resource_limits_supported"] == true && bot["team"]["role"] == "admin"
}

pub(super) fn ads(bot: &Value) -> impl Iterator<Item = (&'static str, &'static str)> + '_ {
    [
        ("google_ads", "Google Ads"),
        ("meta_ads", "Meta Ads"),
        ("x_ads", "X Ads"),
    ]
    .into_iter()
    .filter(|(id, _)| {
        admin(bot) && (*id == "google_ads" || bot.list("ad_platforms").iter().any(|v| v == *id))
    })
}

pub(super) fn account_title(bot: &Value) -> &'static str {
    if bot["ad_platforms"].is_array() {
        "广告账户"
    } else {
        "报表账户"
    }
}

fn disclosure(
    k: &Kit,
    key: &'static str,
    title: String,
    summary: String,
    open: bool,
    on_open: impl Fn(&mut State) + 'static,
) -> El {
    let label = if summary.is_empty() {
        title.clone()
    } else {
        format!("{title}, {summary}")
    };
    let line = crate::view::list_row::boxed(
        k,
        line_raw(&title, k)
            .pl(if key == "folders" { 10.0 } else { 22.0 })
            .key(format!("bot-resource-{key}"))
            .role("button")
            .label(label)
            .expanded(open)
            .focusable(true)
            .press_on_return()
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(muted(summary, k))
                    .child(crate::view::disclosure_chevron(k, open)),
            ),
    )
    .on_press(move |s: &mut State| {
        if !s.bot_details.resources_open.remove(key) {
            s.bot_details.resources_open.insert(key);
            on_open(s);
        }
    });
    let scope = match key {
        "delivery" if open => tr("仅允许经确认后另存副本。不会覆盖已有文件。"),
        "private-members" if open => tr("仅增加私聊权限。主对话和审批权限仍按原设置执行。"),
        _ => return line,
    };
    col()
        .w_full()
        .child(line)
        .child(muted(scope, k).min_w(0.).pl(34.).pr(10.).pb(6.))
}

fn fetch(s: &mut State, bot: &str, source: &'static str) {
    request(
        s,
        BotAction::ReadResourceOptions {
            bot: bot.to_owned(),
            source,
        },
        Resource::ResourceOptions(bot.to_owned(), source),
    );
}

fn folder_sources(delivery: bool, links: bool) -> impl Iterator<Item = &'static str> {
    ["files", "company"]
        .into_iter()
        .chain(delivery.then_some("delivery"))
        .chain(links.then_some("links"))
}

fn folders_summary(s: &State, bot: &str, delivery: bool, links: bool, open: bool) -> String {
    if open {
        return String::new();
    }
    let mut any_reading = false;
    let mut any_loaded = false;
    let mut any_restricted = false;
    let mut total_targets = 0usize;
    for source in folder_sources(delivery, links) {
        let path = Resource::ResourceOptions(bot.to_owned(), source).path();
        if s.bot_details.errors.contains_key(&path) {
            return tr("不可用");
        }
        if s.bot_details.reading.contains(&path) {
            any_reading = true;
        }
        let Some(data) = s.panel_cache.get(&path).filter(|d| d["source"] == source) else {
            continue;
        };
        let Some(revision) = data["revision"].as_i64() else {
            continue;
        };
        any_loaded = true;
        if revision > 0 {
            if source != "links" {
                any_restricted = true;
            }
            total_targets += data.list("targets").len();
        }
    }
    if any_reading {
        tr("加载中")
    } else if any_loaded {
        if total_targets > 0 || any_restricted {
            genmubot_client_core::i18n::t("已选 {0} 项", &[&total_targets.to_string()])
        } else {
            tr("沿用原权限")
        }
    } else {
        String::new()
    }
}

pub(super) fn folders(s: &State, k: &Kit, config: &Value, id: &str) -> El {
    let delivery = config["delivery_supported"] == true;
    let can_add_links = !config.list("resource_formats").is_empty();
    let read_links = can_add_links || config["link_removal_supported"] == true;
    let show_links = can_add_links
        || (read_links
            && s.panel_cache
                .get(&Resource::ResourceOptions(id.to_owned(), "links").path())
                .is_some_and(|data| data["source"] == "links" && !data.list("targets").is_empty()));
    let open = s.bot_details.resources_open.contains("folders");
    let summary = folders_summary(s, id, delivery, show_links, open);
    let bot = id.to_owned();
    let mut items = vec![disclosure(
        k,
        "folders",
        tr("可用资料"),
        summary,
        open,
        move |s| {
            if show_links && s.bot_details.resources_open.contains("links") {
                super::super::preview::close(s);
            }
            for source in folder_sources(delivery, read_links) {
                fetch(s, &bot, source);
            }
        },
    )];
    if open {
        items.extend(choices(s, k, id, "files", "公司资料"));
        items.extend(choices(s, k, id, "company", "公司空间"));
        if delivery {
            items.extend(choices(s, k, id, "delivery", "交付目录"));
        }
        if show_links {
            items.extend(choices(s, k, id, "links", "业务链接"));
        }
    }
    rows(k, items)
}

fn save(s: &mut State, bot: &str, source: &'static str, revision: i64, targets: Vec<Value>) {
    queue(
        s,
        BotAction::SetResourceLimit {
            bot: bot.to_owned(),
            source,
            revision,
            targets,
        },
    );
}

// Keep long pickers inside the existing pane. Remember expansion independently per source.
fn page(s: &State, k: &Kit, more: &'static str, count: usize) -> (usize, Option<El>) {
    let expanded = s.bot_details.resources_open.contains(more);
    let toggle = if count > 8 {
        let caption = if expanded {
            tr("收起")
        } else {
            tr("全部显示")
        };
        Some(
            line("", k).pl(34.0).child(
                super::super::super::text_link(
                    k,
                    &format!("bot-resource-{more}"),
                    &caption,
                    move |s| {
                        if expanded {
                            s.bot_details.resources_open.remove(more);
                        } else {
                            s.bot_details.resources_open.insert(more);
                        }
                    },
                )
                .press_on_return(),
            ),
        )
    } else {
        None
    };
    (if expanded { count } else { count.min(8) }, toggle)
}

pub(super) fn choices(
    s: &State,
    k: &Kit,
    bot: &str,
    source: &'static str,
    title: &'static str,
) -> Vec<El> {
    let path = Resource::ResourceOptions(bot.to_owned(), source).path();
    let data = s
        .panel_cache
        .get(&path)
        .filter(|data| data["source"] == source);
    let reading = s.bot_details.reading.contains(&path);
    let open = s.bot_details.resources_open.contains(source);
    let revision = data.and_then(|v| v["revision"].as_i64());
    let chosen = data.and_then(|v| v["targets"].as_array());
    let failed = s.bot_details.errors.contains_key(&path);
    let summary = match (revision, chosen) {
        _ if reading => tr("加载中"),
        _ if failed && !open => tr("不可用"),
        (Some(0), _) if matches!(source, "links" | "delivery") => tr("未配置"),
        (Some(0), _) => tr("沿用原权限"),
        (Some(_), Some(targets)) => {
            let only = match targets.as_slice() {
                [one] if !open && data.is_some_and(|v| v["available"] == true) => one
                    .str_nonempty("path")
                    .or_else(|| one.str_nonempty("name"))
                    .or_else(|| one.str_nonempty("customer_id")),
                _ => None,
            };
            only.filter(|v| {
                rune::text::measure(v, &[], font(k, 13., 400.), None).0
                    <= crate::view::field::label_width(k)
            })
            .map(str::to_owned)
            .unwrap_or_else(|| {
                genmubot_client_core::i18n::t("已选 {0} 项", &[&targets.len().to_string()])
            })
        }
        _ => String::new(),
    };
    let id = bot.to_owned();
    let picker = disclosure(k, source, tr(title), summary, open, move |s| {
        if source == "links" {
            super::super::preview::close(s);
        }
        if source.ends_with("_ads")
            || !s
                .panel_cache
                .contains_key(&Resource::ResourceOptions(id.clone(), source).path())
        {
            fetch(s, &id, source);
        }
    });
    let mut items = vec![picker];
    if !open {
        return items;
    }
    let disabled = locked(s) || reading || failed;
    if !reading && (failed || data.is_none_or(|v| v["available"] != true)) {
        let id = bot.to_owned();
        let message = s
            .bot_details
            .errors
            .get(&path)
            .cloned()
            .unwrap_or_else(|| tr("不可用"));
        items.push(crate::view::notice::validation(k, message).child(button(
            k,
            format!("bot-retry-{source}"),
            tr("重试"),
            locked(s),
            move |s| fetch(s, &id, source),
        )));
    }
    let (Some(data), Some(revision), Some(chosen)) = (data, revision, chosen) else {
        return items;
    };
    if source == "links" {
        items.extend(link_editor(s, k, bot, data, revision, disabled));
        return items;
    }
    if (revision == 0 && source != "delivery") || chosen.len() > 1 {
        let id = bot.to_owned();
        items.push(line("", k).justify_end().child(button(
            k,
            format!("bot-clear-{source}"),
            tr("全部停用"),
            disabled,
            move |s| save(s, &id, source, revision, Vec::new()),
        )));
    }
    // Preserve the directory order as switches are toggled. Disconnected selections
    // remain removable even when discovery returns no candidates.
    let mut seen = std::collections::HashSet::new();
    let mut targets = Vec::new();
    for option in data.list("options") {
        let target = &option["target"];
        if target.is_object() && seen.insert(target) {
            targets.push((target, Some(option)));
        }
    }
    targets.extend(
        chosen
            .iter()
            .filter(|t| !seen.contains(*t))
            .map(|t| (t, None)),
    );
    let selected: std::collections::HashSet<_> = chosen.iter().collect();
    if targets.is_empty() && !reading && data["available"] == true {
        items.push(line("", k).child(muted(tr("无"), k)));
    }
    let more = match source {
        "google_ads" => "more-ads",
        "meta_ads" => "more-meta",
        "x_ads" => "more-x",
        "company" => "more-company",
        "delivery" => "more-delivery",
        _ => "more-files",
    };
    let (visible, toggle) = page(s, k, more, targets.len());
    for (index, (target, option)) in targets.into_iter().take(visible).enumerate() {
        let active = selected.contains(target);
        let name = option.and_then(|o| o["name"].as_str()).unwrap_or_default();
        let offline = if option.is_none() {
            tr("不可用")
        } else {
            String::new()
        };
        let manager = target["login_customer_id"]
            .as_str()
            .map(|v| format!("{} {v}", tr("经理账号")))
            .unwrap_or_default();
        let (title, content) = identity(
            k,
            &[
                target["path"].as_str().unwrap_or(name),
                target["customer_id"]
                    .as_str()
                    .filter(|v| *v != name)
                    .unwrap_or_default(),
                &manager,
                &offline,
            ],
        );
        let (id, target) = (bot.to_owned(), target.clone());
        let row = crate::view::list_row::switch_row_with(
            k,
            format!("bot-resource-{source}-{index}"),
            title,
            Some(content),
            active,
            disabled || (!active && chosen.len() >= 1000),
            move |s| {
                let Some(saved) = s
                    .panel_cache
                    .get(&Resource::ResourceOptions(id.clone(), source).path())
                else {
                    return;
                };
                if saved["revision"] != revision {
                    return;
                }
                let mut next = saved.list("targets").to_vec();
                if active {
                    next.retain(|v| *v != target);
                } else {
                    if source == "google_ads" {
                        // The direct login and a manager may both list the same customer.
                        next.retain(|v| v["customer_id"] != target["customer_id"]);
                    }
                    next.push(target.clone());
                }
                save(s, &id, source, revision, next);
            },
        );
        items.push(row.pl(34.0).min_h(32.).press_on_return());
    }
    items.extend(toggle);
    items
}

pub(super) fn private_chat(s: &State, k: &Kit, bot: &Value, id: &str, disabled: bool) -> Vec<El> {
    let selected = bot["team"].list("private_members");
    let private = bot["team"]["private"] == true;
    let target = id.to_owned();
    let change = move |s: &mut State| change_sharing(s, &target, json!({"private":!private}));
    let mut items = vec![switch_line(
        k,
        "bot-private-chat",
        tr("允许私密聊天"),
        private,
        disabled,
        change,
    )];
    if !private
        || !bot["team"]["private_members"].is_array()
        || (bot["team"]["department"] == "" && selected.is_empty())
    {
        return items;
    }
    let key = "private-members";
    let open = s.bot_details.resources_open.contains(key);
    let summary = if selected.is_empty() {
        tr("未配置")
    } else {
        genmubot_client_core::i18n::t("已选 {0} 项", &[&selected.len().to_string()])
    };
    items.push(disclosure(
        k,
        key,
        tr("指定成员可私聊"),
        summary,
        open,
        |_| {},
    ));
    if !open {
        return items;
    }
    let data = s.panel_cache.get(crate::view::panels::TEAM_ORG);
    let mut people = std::collections::BTreeMap::new();
    if let Some(org) = data {
        for person in org.list("private_chat_members") {
            if let Some(user) = person.str_nonempty("user") {
                people.insert(user, person.str_nonempty("name").unwrap_or(user));
            }
        }
    }
    for item in selected {
        if let Some(user) = item.as_str() {
            people.entry(user).or_insert(user);
        }
    }
    if people.is_empty() {
        items.push(
            muted(tr(if data.is_some() { "无" } else { "加载中" }), k)
                .pl(22.0)
                .pr(10.0)
                .py(6.0)
                .wrap_anywhere(),
        );
    }
    let (visible, toggle) = page(s, k, "more-members", people.len());
    for (i, (user, name)) in people.into_iter().take(visible).enumerate() {
        let active = selected.iter().any(|v| v == user);
        let (label, content) = identity(k, &[name, if name == user { "" } else { user }]);
        let (target, member) = (id.to_owned(), user.to_owned());
        items.push(
            crate::view::list_row::switch_row_with(
                k,
                format!("bot-private-member-{i}"),
                label,
                Some(content),
                active,
                locked(s),
                move |s| {
                    change_sharing(
                        s,
                        &target,
                        json!({"private_member":{"user":member,"enabled":!active}}),
                    )
                },
            )
            .pl(34.0)
            .min_h(32.)
            .press_on_return(),
        );
    }
    items.extend(toggle);
    items
}

fn link_formats<'a>(s: &'a State, bot: &str) -> impl Iterator<Item = &'a str> {
    s.bots
        .iter()
        .find(|b| b["id"] == bot)
        .into_iter()
        .flat_map(|b| b.list("resource_formats"))
        .filter_map(Value::as_str)
}

const PROJECT_PATH: &str = "/admin/{project}/entries";

pub(in crate::view::bot_details) fn normalize_link(
    s: &State,
    bot: &str,
    raw: &str,
) -> Option<String> {
    let raw = raw.trim();
    let mut project_url = false;
    for format in link_formats(s, bot) {
        let Some((base, suffix)) = format.split_once(PROJECT_PATH) else {
            continue;
        };
        let prefix = format!("{base}/admin/");
        let (project, query) = if let Some(rest) = raw.strip_prefix(&prefix) {
            project_url = true;
            let (path, query) = rest.split_at(rest.find('?').unwrap_or(rest.len()));
            let path = path.trim_end_matches('/');
            (path.strip_suffix("/entries").unwrap_or(path), query)
        } else {
            (raw, "")
        };
        if !(1..=63).contains(&project.len())
            || project.starts_with('-')
            || project.ends_with('-')
            || !project
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            continue;
        }
        // A localized template needs an explicit choice. Never invent a default language.
        let supported = match (
            suffix
                .strip_prefix("?locale={")
                .and_then(|v| v.strip_suffix('}')),
            query.strip_prefix("?locale="),
        ) {
            (Some(choices), Some(locale)) => choices.split('|').any(|v| v == locale),
            _ => suffix.is_empty() && query.is_empty(),
        };
        if supported {
            let link = format!("{prefix}{project}/entries{query}");
            return valid_business_link(&link).then_some(link);
        }
    }
    (!project_url && valid_business_link(raw)).then(|| raw.to_owned())
}

fn valid_business_link(normalized: &str) -> bool {
    normalized.starts_with("https://")
        && normalized.len() <= 320
        && !normalized.contains(['@', '#', '{', '}'])
        && !normalized.chars().any(char::is_whitespace)
        && normalized.bytes().all(|b| b.is_ascii_graphic())
        && url::Url::parse(normalized).is_ok()
}

fn link_editor(
    s: &State,
    k: &Kit,
    bot: &str,
    data: &Value,
    revision: i64,
    disabled: bool,
) -> Vec<El> {
    let mut items = Vec::new();
    let chosen = data.list("targets");
    let (visible, toggle) = page(s, k, "more-links", chosen.len());
    for (index, link) in chosen.iter().take(visible).enumerate() {
        let id = bot.to_owned();
        let remove = link.clone();
        let name = link["name"].as_str().unwrap_or_default();
        let address = link["address"].as_str().unwrap_or_default();
        let (_, fields) = identity(k, &[name, address]);
        let target = if name.is_empty() { address } else { name };
        items.push(line("", k).pl(34.).py(5.).child(fields).child(
            super::super::super::icon_button_off_corner(
                format!("bot-remove-link-{index}"),
                format!("{}, {target}", tr("移除")),
                &super::super::super::icons::TRASH_2,
                28.0,
                crate::theme::radius::XS,
                k,
                disabled,
                move |s| {
                    let Some(saved) = s
                        .panel_cache
                        .get(&Resource::ResourceOptions(id.clone(), "links").path())
                    else {
                        return;
                    };
                    if saved["revision"] != revision {
                        return;
                    }
                    let mut next = saved.list("targets").to_vec();
                    next.retain(|item| item != &remove);
                    if next.is_empty() {
                        super::super::preview::close(s);
                    }
                    save(s, &id, "links", revision, next);
                },
            ),
        ));
    }
    items.extend(toggle);
    let formats: Vec<_> = link_formats(s, bot).collect();
    if formats.is_empty() {
        return items;
    }
    let keys = ["name", "address"].map(|field| format!("bot-link-edit-{bot}-{field}"));
    // An in-progress first edit survives another administrator adding a link.
    if !chosen.is_empty() && !keys.iter().any(|key| s.edits.contains_key(key)) {
        items.push(line("", k).justify_end().child(button(
            k,
            "bot-link-new",
            tr("添加链接"),
            disabled,
            move |s| {
                super::super::preview::close(s);
                s.edits.entry(keys[0].clone()).or_default();
            },
        )));
        return items;
    }
    let mut form = col().min_w(0.).gap(8.).pl(34.).pr(10.).py(8.);
    let fields = keys.map(|key| {
        let edit = s.edits.get(&key).cloned().unwrap_or_default();
        (key, edit)
    });
    let name = fields[0].1.text.trim();
    let raw_address = fields[1].1.text.trim();
    let address = normalize_link(s, bot, raw_address);
    let invalid = if name.chars().count() > 64 || name.chars().any(char::is_control) {
        Some((0, "名称最多 64 个字符。"))
    } else if chosen.iter().any(|v| {
        v["name"]
            .as_str()
            .is_some_and(|n| n.to_lowercase() == name.to_lowercase())
    }) {
        Some((0, "名称或链接已存在。"))
    } else if !raw_address.is_empty() && address.is_none() {
        Some((1, "请填写受支持的 HTTPS 链接。"))
    } else if address
        .as_ref()
        .is_some_and(|address| chosen.iter().any(|v| v["address"] == *address))
    {
        Some((1, "名称或链接已存在。"))
    } else {
        None
    };
    let missing = fields
        .iter()
        .find(|(_, edit)| edit.text.trim().is_empty())
        .map(|(key, _)| key.clone());
    for (i, (key, edit)) in fields.iter().enumerate() {
        let label = tr(["名称", "链接"][i]);
        let error = invalid.filter(|(at, _)| *at == i).map(|(_, msg)| msg);
        let mut state = crate::view::field::state(s, key, edit);
        state = state
            .invalid(state.invalid || error.is_some())
            .disabled(disabled);
        let input = crate::theme::well_state(
            k,
            TextInput::new(edit)
                .label(label.clone())
                .disabled(disabled)
                .invalid(state.invalid)
                .width(None)
                .on_edit({
                    let key = key.clone();
                    move |s: &mut State| s.edits.entry(key.clone()).or_default()
                })
                .plain()
                .build(k),
            state,
        )
        .key(key.clone());
        form = form.child(crate::view::field::field(k, label, false, input));
        if let Some(message) = error {
            form = form.child(crate::view::field::field_error(k, tr(message)));
        }
    }
    if formats
        .iter()
        .any(|f| f.contains("/admin/{project}/entries?locale="))
        && !formats.iter().any(|f| f.ends_with(PROJECT_PATH))
    {
        let open = s.bot_details.resources_open.contains("link-formats");
        form = form.child(disclosure(
            k,
            "link-formats",
            tr("链接格式"),
            String::new(),
            open,
            |_| {},
        ));
        if open {
            for example in formats {
                form = form.child(muted(example.to_owned(), k).wrap_anywhere());
            }
        }
    }
    let first = chosen.is_empty();
    let (id, cancel_id) = (bot.to_owned(), bot.to_owned());
    let mut next = chosen.to_vec();
    next.push(json!({"name":name,"address":address}));
    form = form.child(
        row()
            .flex_wrap()
            .justify_end()
            .gap(6.)
            .child(
                crate::theme::Button::new(tr("取消"))
                    .variant(rune_kit::ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .disabled(locked(s))
                    .on_press(move |s| {
                        if first {
                            s.bot_details.resources_open.remove("links");
                        }
                        s.bot_details.resources_open.remove("link-formats");
                        for key in ["name", "address"] {
                            s.edits.remove(&format!("bot-link-edit-{cancel_id}-{key}"));
                        }
                    })
                    .build(k)
                    .key("bot-link-cancel"),
            )
            .child(
                crate::theme::Button::new(tr("添加"))
                    .variant(rune_kit::ButtonVariant::Submit)
                    .control_size(ControlSize::Small)
                    .disabled(disabled || invalid.is_some())
                    .loading(s.busy)
                    .on_press(move |s: &mut State| {
                        if let Some(key) = &missing {
                            return crate::view::field::ask_for(s, key, |s| {
                                s.edits.entry(key.clone()).or_default()
                            });
                        }
                        save(s, &id, "links", revision, next.clone());
                    })
                    .build(k)
                    .key("bot-link-save"),
            ),
    );
    items.push(form);
    items
}
