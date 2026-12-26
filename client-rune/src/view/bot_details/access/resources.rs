//! A selection belongs to a single Bot and source. Never infer permission from a
//! connected application, or from an old response for another Bot.
use super::*;

pub(super) fn admin(bot: &Value) -> bool {
    bot["resource_limits_supported"] == true && bot["team"]["role"] == "admin"
}

fn disclosure(
    k: &Kit,
    key: &'static str,
    title: &'static str,
    summary: String,
    open: bool,
    press: impl Fn(&mut State) + 'static,
) -> El {
    let label = format!("{} {summary}", tr(title)).trim_end().to_owned();
    crate::view::list_row::states(
        k,
        line(title, k)
            .pl(if key == "folders" { 10.0 } else { 22.0 })
            .key(format!("bot-resource-{key}"))
            .role("button")
            .label(label)
            .expanded(open)
            .focusable(true)
            .radius(crate::theme::radius::MD)
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(muted(summary, k))
                    .child(crate::view::disclosure_chevron(k, open)),
            ),
        false,
    )
    .on_press(press)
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

pub(super) fn folders(s: &State, k: &Kit, id: &str) -> El {
    let open = s.bot_details.resources_open.contains("folders");
    let bot = id.to_owned();
    let mut items = vec![disclosure(
        k,
        "folders",
        "可用资料",
        String::new(),
        open,
        move |s| {
            if open {
                s.bot_details.resources_open.remove("folders");
            } else {
                s.bot_details.resources_open.insert("folders");
                for source in ["files", "company"] {
                    fetch(s, &bot, source);
                }
            }
        },
    )];
    if open {
        items.extend(choices(s, k, id, "files", "公司资料"));
        items.extend(choices(s, k, id, "company", "公司空间"));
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

fn label(target: &Value, name: &str) -> String {
    if let Some(path) = target["path"].as_str() {
        return path.to_owned();
    }
    let id = target["customer_id"].as_str().unwrap_or_default();
    let login = target["login_customer_id"]
        .as_str()
        .map(|manager| format!(" ({manager})"))
        .unwrap_or_default();
    format!("{name} {id}{login}").trim().to_owned()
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
    let summary = match (revision, chosen) {
        (Some(0), _) => tr("沿用原权限"),
        (Some(_), Some(targets)) => {
            genmubot_client_core::i18n::t("已选 {0} 项", &[&targets.len().to_string()])
        }
        _ if reading => tr("加载中"),
        _ => String::new(),
    };
    let id = bot.to_owned();
    let mut items = vec![disclosure(k, source, title, summary, open, move |s| {
        if open {
            s.bot_details.resources_open.remove(source);
        } else {
            s.bot_details.resources_open.insert(source);
            if source == "google_ads"
                || !s
                    .panel_cache
                    .contains_key(&Resource::ResourceOptions(id.clone(), source).path())
            {
                fetch(s, &id, source);
            }
        }
    })];
    if !open {
        return items;
    }
    let failed = s.bot_details.errors.contains_key(&path);
    let disabled = locked(s) || reading || failed;
    if let Some(error) = error(s, &path, k) {
        items.push(error);
    }
    if !reading && (failed || data.is_none_or(|v| v["available"] != true)) {
        let id = bot.to_owned();
        items.push(line("不可用", k).child(button(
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
    if revision == 0 || chosen.len() > 1 {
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
        "company" => "more-company",
        _ => "more-files",
    };
    let expanded = s.bot_details.resources_open.contains(more);
    let count = targets.len();
    let visible = if expanded { count } else { count.min(8) };
    for (index, (target, option)) in targets.into_iter().take(visible).enumerate() {
        let active = selected.contains(target);
        let name = option.and_then(|o| o["name"].as_str()).unwrap_or_default();
        let mut title = label(target, name);
        if option.is_none() {
            title = format!("{title} ({})", tr("不可用"));
        }
        let (id, target) = (bot.to_owned(), target.clone());
        let row = switch_line(
            k,
            format!("bot-resource-{source}-{index}"),
            title.clone(),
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
                    next.push(target.clone());
                }
                save(s, &id, source, revision, next);
            },
        );
        items.push(row.pl(34.0).help(title));
    }
    if count > 8 {
        let caption = if expanded {
            tr("收起")
        } else {
            tr("全部显示")
        };
        items.push(line("", k).child(super::super::super::text_link(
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
        )));
    }
    items
}
