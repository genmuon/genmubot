//! The same inline provider list in personal and team conversations.
use super::{State, models, tr};
use crate::{
    theme::font,
    view::{disclosure_chevron, icons, menu::line, panels::providers::brands},
};
use rune::{El, col, icon, row, text};
use rune_kit::Kit;
use serde_json::Value;

pub(super) const ROW: f32 = 36.0;

fn source(group: &Value) -> &str {
    group["key"].as_str().unwrap_or_default()
}

fn source_key(group: &Value) -> String {
    if group["vendor"].is_string() {
        format!("vendor-{}", source(group))
    } else {
        source(group).to_owned()
    }
}

fn source_name(group: &Value) -> &str {
    group["name"].as_str().unwrap_or_else(|| source(group))
}

pub(super) fn scope(k: &Kit, shared: bool) -> El {
    let (icon_id, caption) = if shared {
        (&icons::USERS, "所有成员")
    } else {
        (&icons::REPLY, "仅当前对话")
    };
    row()
        .w_full()
        .h(32.0)
        .center_y()
        .gap(5.0)
        .px(8.0)
        .child(icon(icon_id, 14.0).color(k.c.icon_base))
        .child(
            text(tr(caption))
                .key("model-scope")
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .truncate()
                .min_w(0.0)
                .grow(1.0),
        )
}

pub(super) fn list(
    s: &State,
    k: &Kit,
    bot: &Value,
    groups: &[Value],
    current: &Value,
    mut option: impl FnMut(&Value, &Value, &str, bool) -> El,
) -> (El, usize) {
    let available = |g: &&Value| g["unavailable"].is_null();
    let expanded = s.model_menu.expanded.clone().or_else(|| {
        let mut usable = groups.iter().filter(available);
        usable
            .clone()
            .find(|group| models::same_source(bot, group))
            .or_else(|| usable.next())
            .map(source_key)
    });
    let mut list = col().key("model-list").w_full();
    let mut rows = 0;
    for (index, group) in groups.iter().enumerate() {
        let key = source_key(group);
        let name = source_name(group);
        rows += 1;
        if let Some(reason) = group["unavailable"].as_str() {
            list = list.child(
                line(
                    k,
                    format!("model-source-{key}"),
                    name.to_owned(),
                    Some(brands::tile(source(group), 22.0, k)),
                    None,
                    false,
                    None,
                    false,
                )
                .h(ROW)
                .role("button")
                .disabled(true)
                .focusable(false)
                .opacity(0.45)
                .help(genmubot_client_core::i18n::t_server(reason)),
            );
            continue;
        }
        let items = group["rows"].as_array().map_or(&[][..], Vec::as_slice);
        // A CLI may run without advertising any concrete model. In that case
        // the provider itself is the choice, never a second "Default" row.
        if let [item] = items
            && models::resolved_id(item).is_none()
        {
            list = list.child(option(group, item, name, true));
            continue;
        }
        let open = expanded.as_deref() == Some(&key);
        let heading = line(
            k,
            format!("model-group-{key}"),
            name.to_owned(),
            Some(brands::tile(source(group), 22.0, k)),
            Some(disclosure_chevron(k, open)),
            false,
            None,
            false,
        )
        .role("button")
        .expanded(open)
        .h(ROW)
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            s.model_menu.expanded = Some(if open { String::new() } else { key.clone() });
            tx.scroll_to("model-list", 0.0, index as f32 * ROW);
        });
        list = list.child(heading);
        if open {
            let mut options = col()
                .key(format!("model-options-{}", source_key(group)))
                .role("radiogroup")
                .label(name)
                .w_full()
                .transition(
                    rune::Transition::offset(0.0, -5.0).springs(rune::SpringPair::new(
                        rune::Spring::from_motion(0.22, 0.0),
                        rune::Spring::NONE,
                    )),
                );
            // Keep the selection in its own group and in reach even for long lists.
            let selected = models::same_source(bot, group) && current["unavailable"] != true;
            let active = |item: &&Value| selected && item["id"] == current["id"];
            for item in items
                .iter()
                .filter(active)
                .chain(items.iter().filter(|item| !active(item)))
            {
                let Some(id) = models::resolved_id(item) else {
                    continue;
                };
                options = options.child(option(
                    group,
                    item,
                    item["name"].as_str().unwrap_or(id),
                    false,
                ));
                rows += 1;
            }
            list = list.child(options);
        }
    }
    (list, rows)
}

pub(super) fn row_for(
    k: &Kit,
    group: &Value,
    item: &Value,
    name: &str,
    direct: bool,
    checked: bool,
) -> El {
    let source = source(group);
    let key = source_key(group);
    let label = if direct {
        name.to_owned()
    } else {
        format!("{name}, {}", source_name(group))
    };
    let key = if direct {
        format!("model-source-{key}")
    } else {
        format!(
            "model-{key}-{}",
            models::resolved_id(item).unwrap_or_default()
        )
    };
    let row = line(
        k,
        key,
        name.to_owned(),
        direct.then(|| brands::tile(source, 22.0, k)),
        None,
        false,
        Some(checked),
        false,
    )
    .label(label.clone())
    .help(label)
    .h(ROW);
    if direct {
        row
    } else {
        row.role("radio").pl(40.0)
    }
}
