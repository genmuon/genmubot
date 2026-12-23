//! The unified Cmd+K search dialog.
use super::super::sidebar::{bot_status, select_status_bot};
use super::super::{connector_widget, font, icon_button, icons, island_dock, space, tabs};
use super::*;
use crate::model::{BotStatus, MemorySearchHit, SearchHit, SearchScope, SpaceSearchHit};
use std::collections::HashSet;
use std::time::Duration;

/// Height of a section header (`pt(6) + pb(2) + ~16pt 12pt line`).
const SECTION_HEADER_H: f32 = 24.0;

#[derive(Clone)]
struct ResolvedWidget {
    id: String,
    name: String,
    emoji: String,
    kind: Option<String>,
    subtitle: Option<String>,
}

#[derive(Clone)]
enum SearchItem {
    Bot { id: String, key: String },
    Widget { widget: ResolvedWidget, key: String },
    Chat { hit: SearchHit, key: String },
    Space { hit: SpaceSearchHit, key: String },
    Memory { hit: MemorySearchHit, key: String },
}

impl SearchItem {
    fn key(&self) -> &str {
        match self {
            Self::Bot { key, .. }
            | Self::Widget { key, .. }
            | Self::Chat { key, .. }
            | Self::Space { key, .. }
            | Self::Memory { key, .. } => key,
        }
    }

    fn activate(&self, s: &mut State, tx: &mut rune::Tx) {
        match self {
            Self::Bot { id, .. } => {
                super::close(s);
                s.error = None;
                select_status_bot(s, id);
            }
            Self::Widget { widget, .. } => {
                super::close(s);
                island_dock::show(s, &widget.id);
            }
            Self::Chat { hit, .. } => jump_to_chat_hit(s, tx, hit),
            Self::Space { hit, .. } => open_space_hit(s, hit),
            Self::Memory { hit, .. } => open_memory_hit(s, hit),
        }
    }
}

fn collapse_preview(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn jump_to_chat_hit(s: &mut State, tx: &mut rune::Tx, hit: &SearchHit) {
    if s.ready && !s.busy && s.selected.as_deref() == Some(hit.bot_id.as_str()) {
        let target_thread = s.normalize_bot_thread(&hit.bot_id, hit.thread.as_deref());
        if s.thread.as_deref() == target_thread
            && let Some(index) = s
                .messages
                .iter()
                .position(|m| crate::presentation::has_entry(m, hit.entry_id))
        {
            crate::view::stage::close(s);
            crate::view::chat_side::close_overlay(s);
            if s.is_room_selected() {
                crate::view::coordination::open_records(s);
            }
            s.error = None;
            s.close_search();
            s.panel = None;
            let key = crate::view::timeline::message_search_target(s, index, hit.entry_id, None);
            s.flash_search_card(index, hit.entry_id, None, tx);
            tx.instant();
            tx.scroll_center_in_instant("chat-scroll", key);
            return;
        }
    }
    s.follow_search_hit(hit);
}

struct Section {
    title: String,
    items: Vec<SearchItem>,
}

#[derive(Clone, Copy, Default)]
struct ScopeCounts {
    chat: usize,
    space: usize,
    memory: usize,
    widgets: usize,
}

impl ScopeCounts {
    fn all(self) -> usize {
        self.chat + self.space + self.memory + self.widgets
    }
}

fn current_query(s: &State) -> bool {
    s.search
        .read
        .as_ref()
        .is_some_and(|read| read.words == s.search.input.text.trim())
}

fn names(s: &State) -> impl Iterator<Item = &Value> {
    let needle = s.search.input.text.trim().to_lowercase();
    s.work_bots().filter(move |bot| {
        bot["id"].is_string()
            && s.search
                .bot_status
                .is_none_or(|status| bot_status(bot) == Some(status))
            && bot["name"]
                .as_str()
                .is_some_and(|name| needle.is_empty() || name.to_lowercase().contains(&needle))
    })
}

fn hits(s: &State) -> impl Iterator<Item = (&SearchHit, &Value)> {
    let current = s.search.bot_status.is_none() && current_query(s);
    s.search
        .hits
        .iter()
        .filter(move |_| current)
        .filter_map(|hit| {
            let bot = s.work_bots().find(|bot| bot["id"] == hit.bot_id.as_str())?;
            Some((hit, bot))
        })
}

fn bot_name(s: &State, bot_id: &str) -> Option<String> {
    s.work_bots()
        .find(|bot| bot["id"] == bot_id)
        .and_then(|bot| bot["name"].as_str())
        .map(str::to_owned)
}

fn local_widget_eligible(s: &State, item: &Value) -> bool {
    let Some(id) = item["id"].as_str() else {
        return false;
    };
    if id.is_empty() || matches!(id, island_dock::BOT | space::BOOKMARK) {
        return false;
    }
    if !connector_widget::visible(s, item) {
        return false;
    }
    item["kind"] == "mail"
        || super::super::widget::is_widget(item)
        || connector_widget::kind(item).is_some()
}

fn resolved_widgets(s: &State, include_when_empty: bool) -> Vec<ResolvedWidget> {
    let words = s.search.input.text.trim();
    if words.is_empty() && !include_when_empty {
        return Vec::new();
    }
    let needle = words.to_lowercase();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in &s.islands {
        if !local_widget_eligible(s, item) {
            continue;
        }
        let id = item["id"].as_str().unwrap_or_default();
        let raw_name = item["name"].as_str().unwrap_or_default();
        let translated = connector_widget::name(item).unwrap_or_else(|| raw_name.to_owned());
        let mail = item["kind"] == "mail";
        let display_name = if mail && translated.contains('@') {
            tr("邮件")
        } else {
            translated
        };
        let kind_str = item["kind"].as_str().unwrap_or_default();
        let matched = needle.is_empty()
            || display_name.to_lowercase().contains(&needle)
            || raw_name.to_lowercase().contains(&needle)
            || (!kind_str.is_empty() && kind_str.to_lowercase().contains(&needle));
        if !matched {
            continue;
        }
        if !seen.insert(id.to_owned()) {
            continue;
        }
        let subtitle = if mail && raw_name.contains('@') {
            Some(raw_name.to_owned())
        } else {
            item["bot_id"]
                .as_str()
                .and_then(|bot_id| bot_name(s, bot_id))
        };
        out.push(ResolvedWidget {
            id: id.to_owned(),
            name: display_name,
            emoji: item["emoji"].as_str().unwrap_or_default().to_owned(),
            kind: item["kind"].as_str().map(str::to_owned),
            subtitle,
        });
    }
    if current_query(s) {
        for hit in &s.search.widget_hits {
            if hit.id.is_empty() || seen.contains(&hit.id) {
                continue;
            }
            let Some(local) = s.islands.iter().find(|item| item["id"] == hit.id.as_str()) else {
                continue;
            };
            if !local_widget_eligible(s, local) {
                continue;
            }
            seen.insert(hit.id.clone());
            let display_name = if !hit.name.is_empty() {
                hit.name.clone()
            } else {
                hit.kind.clone().unwrap_or_else(|| hit.id.clone())
            };
            let subtitle = hit.bot_id.as_deref().and_then(|bot_id| bot_name(s, bot_id));
            out.push(ResolvedWidget {
                id: hit.id.clone(),
                name: display_name,
                emoji: hit.emoji.clone().unwrap_or_default(),
                kind: hit.kind.clone(),
                subtitle,
            });
        }
    }
    out
}

fn unique_key(seen: &mut HashSet<String>, base: String) -> String {
    if seen.insert(base.clone()) {
        return base;
    }
    for suffix in 1usize.. {
        let candidate = format!("{base}-{suffix}");
        if seen.insert(candidate.clone()) {
            return candidate;
        }
    }
    unreachable!()
}

fn build_sections_and_counts(s: &State) -> (Vec<Section>, ScopeCounts) {
    let scope = s.search.scope;
    let current = current_query(s);
    let mut sections = Vec::new();
    let mut keys = HashSet::new();
    let mut chat_count = 0usize;

    if matches!(scope, SearchScope::All | SearchScope::Chat) {
        let bots: Vec<SearchItem> = names(s)
            .map(|bot| {
                let id = bot["id"].as_str().unwrap_or_default().to_owned();
                let key = unique_key(&mut keys, format!("search-bot-{id}"));
                SearchItem::Bot { id, key }
            })
            .collect();
        chat_count += bots.len();
        if !bots.is_empty() {
            sections.push(Section {
                title: if s.search.bot_status == Some(BotStatus::Working) {
                    genmubot_client_core::i18n::t("{0} 个 Bot 在工作", &[&bots.len().to_string()])
                } else {
                    "Bot".to_owned()
                },
                items: bots,
            });
        }
    }

    let widgets_count = if matches!(scope, SearchScope::All | SearchScope::Widgets) {
        let words_empty = s.search.input.text.trim().is_empty();
        let resolved = resolved_widgets(s, scope == SearchScope::Widgets);
        let count = if words_empty { 0 } else { resolved.len() };
        let widgets: Vec<SearchItem> = resolved
            .into_iter()
            .map(|widget| {
                let key = unique_key(&mut keys, format!("search-widget-{}", widget.id));
                SearchItem::Widget { widget, key }
            })
            .collect();
        if !widgets.is_empty() {
            sections.push(Section {
                title: tr("挂件"),
                items: widgets,
            });
        }
        count
    } else {
        resolved_widgets(s, false).len()
    };

    if matches!(scope, SearchScope::All | SearchScope::Chat) {
        let chat: Vec<SearchItem> = hits(s)
            .map(|(hit, _)| {
                let key = unique_key(&mut keys, format!("search-hit-{}", hit.entry_id));
                SearchItem::Chat {
                    hit: hit.clone(),
                    key,
                }
            })
            .collect();
        chat_count += chat.len();
        if !chat.is_empty() {
            sections.push(Section {
                title: tr("聊天记录"),
                items: chat,
            });
        }
    } else {
        chat_count = names(s).count() + hits(s).count();
    }

    let space_count = if current {
        s.search.space_hits.len()
    } else {
        0
    };
    if current && matches!(scope, SearchScope::All | SearchScope::Space) {
        let space_items: Vec<SearchItem> = s
            .search
            .space_hits
            .iter()
            .map(|hit| {
                let key = unique_key(&mut keys, format!("search-space-{}", hit.path));
                SearchItem::Space {
                    hit: hit.clone(),
                    key,
                }
            })
            .collect();
        if !space_items.is_empty() {
            sections.push(Section {
                title: tr("资料空间"),
                items: space_items,
            });
        }
    }

    let memory_count = if current {
        s.search.memory_hits.len()
    } else {
        0
    };
    if current && matches!(scope, SearchScope::All | SearchScope::Memory) {
        let memory_items: Vec<SearchItem> = s
            .search
            .memory_hits
            .iter()
            .map(|hit| {
                let id_part = if hit.path.is_empty() {
                    hit.kind.as_str()
                } else {
                    hit.path.as_str()
                };
                let key = unique_key(&mut keys, format!("search-memory-{id_part}"));
                SearchItem::Memory {
                    hit: hit.clone(),
                    key,
                }
            })
            .collect();
        if !memory_items.is_empty() {
            sections.push(Section {
                title: tr("记忆与技能"),
                items: memory_items,
            });
        }
    }

    let counts = ScopeCounts {
        chat: chat_count,
        space: space_count,
        memory: memory_count,
        widgets: widgets_count,
    };
    (sections, counts)
}

fn flat_items(s: &State) -> Vec<SearchItem> {
    build_sections_and_counts(s)
        .0
        .into_iter()
        .flat_map(|section| section.items)
        .collect()
}

fn open_space_hit(s: &mut State, hit: &SpaceSearchHit) {
    let raw = hit.path.trim().trim_matches('/');
    let path = if raw.starts_with("mine/")
        || raw == "mine"
        || raw.starts_with("company/")
        || raw == "company"
        || raw.starts_with("files/")
        || raw == "files"
        || raw.starts_with("bots/")
    {
        raw.to_owned()
    } else if !hit.scope.is_empty() && !raw.is_empty() {
        format!("{}/{}", hit.scope.trim_matches('/'), raw)
    } else {
        raw.to_owned()
    };
    if !path.is_empty() {
        space::go_to(s, &path);
    }
    if s.panel.as_deref() == Some("search") {
        super::close(s);
        island_dock::show_space(s);
    }
}

fn open_memory_hit(s: &mut State, hit: &MemorySearchHit) {
    match hit.kind.as_str() {
        "shared_memory" => {
            let path = if hit.path.is_empty() {
                "shared"
            } else {
                hit.path.as_str()
            };
            space::reveal(s, path);
        }
        "persona" => {
            let path = if !hit.path.is_empty() {
                hit.path.clone()
            } else if let Some(bot_id) = hit.bot_id.as_deref().filter(|id| !id.is_empty()) {
                format!("bots/{bot_id}/persona")
            } else {
                super::close(s);
                island_dock::show_space(s);
                return;
            };
            space::reveal(s, &path);
        }
        "memory" => {
            let path = if !hit.path.is_empty() {
                hit.path.clone()
            } else if let Some(bot_id) = hit.bot_id.as_deref().filter(|id| !id.is_empty()) {
                format!("bots/{bot_id}/memory")
            } else {
                super::close(s);
                island_dock::show_space(s);
                return;
            };
            space::reveal(s, &path);
        }
        "skill" => {
            let path = if !hit.path.is_empty() {
                hit.path.clone()
            } else if let Some(bot_id) = hit.bot_id.as_deref().filter(|id| !id.is_empty()) {
                if !hit.name.is_empty() {
                    format!("bots/{bot_id}/skills/{}", hit.name)
                } else {
                    format!("bots/{bot_id}/skills")
                }
            } else {
                super::close(s);
                island_dock::show_space(s);
                return;
            };
            space::show(s, &path);
        }
        _ => {
            if !hit.path.is_empty() {
                space::show(s, &hit.path);
            } else {
                super::close(s);
                island_dock::show_space(s);
            }
        }
    }
}

fn memory_kind_label(kind: &str) -> String {
    match kind {
        "shared_memory" => tr("共享记忆"),
        "memory" => tr("记忆"),
        "persona" => tr("人格"),
        "skill" => tr("技能文档"),
        _ => tr("记忆"),
    }
}

fn format_space_path(path: &str) -> String {
    let trimmed = path.trim().trim_matches('/');
    if let Some(rest) = trimmed.strip_prefix("mine/") {
        format!("{} › {}", tr("我的资料"), rest.replace('/', " › "))
    } else if trimmed == "mine" {
        tr("我的资料")
    } else if let Some(rest) = trimmed
        .strip_prefix("company/")
        .or_else(|| trimmed.strip_prefix("files/"))
    {
        format!("{} › {}", tr("公司资料"), rest.replace('/', " › "))
    } else if matches!(trimmed, "company" | "files") {
        tr("公司资料")
    } else {
        trimmed.to_owned()
    }
}

fn scope_tab_entries(
    s: &State,
    counts: ScopeCounts,
) -> [(SearchScope, &'static str, &'static rune::Icon, String); 5] {
    let show_counts = !s.search.input.text.trim().is_empty();
    [
        (
            SearchScope::All,
            "search-scope-all",
            &icons::SEARCH,
            "全部",
            counts.all(),
        ),
        (
            SearchScope::Chat,
            "search-scope-chat",
            &super::icons::BOT,
            "聊天",
            counts.chat,
        ),
        (
            SearchScope::Space,
            "search-scope-space",
            &super::icons::FOLDER,
            "资料空间",
            counts.space,
        ),
        (
            SearchScope::Memory,
            "search-scope-memory",
            &icons::BOOKMARK,
            "记忆与技能",
            counts.memory,
        ),
        (
            SearchScope::Widgets,
            "search-scope-widgets",
            &icons::LAYOUT_DASHBOARD,
            "挂件",
            counts.widgets,
        ),
    ]
    .map(|(scope, key, glyph, label, count)| {
        let title = if show_counts && count > 0 {
            format!("{} ({count})", tr(label))
        } else {
            tr(label)
        };
        (scope, key, glyph, title)
    })
}

/// Single-row scope tab strip height (`2pt` track inset top & bottom + `tabs::HEIGHT`).
const SCOPE_TABS_H: f32 = tabs::HEIGHT + 4.0;

pub(in crate::view) fn height(s: &State, _k: &Kit, _width: f32) -> f32 {
    let scope = s.search.scope;
    let current = current_query(s);
    let mut content = 0.0f32;
    if matches!(scope, SearchScope::All | SearchScope::Chat) {
        let mut bot_rows = 0.0f32;
        let mut any_bot = false;
        for _ in names(s) {
            any_bot = true;
            bot_rows += 44.0;
        }
        if any_bot {
            content += SECTION_HEADER_H + bot_rows;
        }
    }
    if matches!(scope, SearchScope::All | SearchScope::Widgets) {
        let widgets = resolved_widgets(s, scope == SearchScope::Widgets);
        if !widgets.is_empty() {
            content += SECTION_HEADER_H + widgets.len() as f32 * 44.0;
        }
    }
    if matches!(scope, SearchScope::All | SearchScope::Chat) {
        let chat_count = hits(s).count();
        if chat_count > 0 {
            content += SECTION_HEADER_H + chat_count as f32 * 54.0;
        }
    }
    if current && matches!(scope, SearchScope::All | SearchScope::Space) {
        let n = s.search.space_hits.len();
        if n > 0 {
            content += SECTION_HEADER_H + n as f32 * 54.0;
        }
    }
    if current && matches!(scope, SearchScope::All | SearchScope::Memory) {
        let n = s.search.memory_hits.len();
        if n > 0 {
            content += SECTION_HEADER_H + n as f32 * 54.0;
        }
    }
    // 10pt top + 32pt field + 6pt gap + scope tabs + 6pt gap + 12pt bottom.
    let extra = if show_status_filter(s) {
        SCOPE_TABS_H + 6.0
    } else {
        0.0
    };
    66.0 + SCOPE_TABS_H + extra + content.max(36.0)
}

pub(super) fn panel(s: &State, k: &Kit) -> El {
    let input = crate::theme::search(
        k,
        TextInput::new(&s.search.input)
            .label(tr("搜索 Bot、聊天、资料、记忆和挂件"))
            .placeholder(tr("搜索"))
            .on_edit(|s: &mut State| &mut s.search.input)
            .on_change(|s: &mut State, tx| {
                s.search.selected_index = 0;
                tx.wake_after(Duration::ZERO);
            })
            // Esc clears the words (or closes when empty); arrows & Enter pick a result.
            .on_key(|s: &mut State, event, tx| {
                if s.search.input.preedit().is_some() {
                    return false;
                }
                if crate::theme::escape_clears(&mut s.search.input, event) {
                    s.search.selected_index = 0;
                    return true;
                }
                if event.mods != rune::Mods::default() {
                    return false;
                }
                match event.key {
                    rune::Key::Down => {
                        let items = flat_items(s);
                        if items.is_empty() {
                            return false;
                        }
                        let current = s.search.selected_index.min(items.len() - 1);
                        let next = (current + 1) % items.len();
                        s.search.selected_index = next;
                        tx.scroll_into_view(items[next].key().to_owned());
                        true
                    }
                    rune::Key::Up => {
                        let items = flat_items(s);
                        if items.is_empty() {
                            return false;
                        }
                        let current = s.search.selected_index.min(items.len() - 1);
                        let next = if current == 0 {
                            items.len() - 1
                        } else {
                            current - 1
                        };
                        s.search.selected_index = next;
                        tx.scroll_into_view(items[next].key().to_owned());
                        true
                    }
                    rune::Key::Enter => {
                        if tx.key_repeat() {
                            return true;
                        }
                        let items = flat_items(s);
                        if let Some(item) =
                            items.get(s.search.selected_index).or_else(|| items.first())
                        {
                            item.activate(s, tx);
                            return true;
                        }
                        false
                    }
                    _ => false,
                }
            }),
        s.search.input.focused,
    )
    .key("chat-search-input")
    .grow(1.0)
    .min_w(0.0);

    let header = row()
        .w_full()
        .center_y()
        .gap(8.0)
        .child(input)
        .child(icon_button(
            "search-close",
            tr("关闭搜索"),
            &icons::X,
            32.0,
            k,
            super::close,
        ));

    let (sections, counts) = build_sections_and_counts(s);
    let filter_bar = scope_tabs(s, k, counts);
    let total_items: usize = sections.iter().map(|section| section.items.len()).sum();
    let selected = if total_items == 0 {
        0
    } else {
        s.search.selected_index.min(total_items - 1)
    };

    let mut results = col()
        .key("search-results")
        .role("list")
        .w_full()
        .min_h(0.0)
        .grow(1.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });

    let mut flat_index = 0usize;
    for (index, section) in sections.into_iter().enumerate() {
        results = results.child(section_header(&section.title, k));
        let start = flat_index;
        flat_index += section.items.len();
        if section.items.len() > 32 {
            // Keep the same result keys so arrow navigation can reveal unmounted rows.
            let items = std::rc::Rc::new(section.items);
            let keys = items.clone();
            let kit = k.clone();
            results = results.child(
                crate::view::virtual_column()
                    .key(format!("search-section-{index}"))
                    .w_full()
                    .virtual_rows(
                        items.len(),
                        44.0,
                        move |_: &State, i| keys[i].key().to_owned().into(),
                        move |s: &State, i| {
                            render_item(s, &kit, items[i].clone(), start + i == selected)
                        },
                    ),
            );
        } else {
            for (i, item) in section.items.into_iter().enumerate() {
                results = results.child(render_item(s, k, item, start + i == selected));
            }
        }
    }

    let words = s.search.input.text.trim();
    if words.len() > 200 {
        results = results.child(crate::view::empty_note(k, "搜索文字太长。"));
    } else if s.search.loading {
        results = results.child(crate::view::loading(k));
    } else if let Some(error) = &s.search.error {
        results = results.child(crate::view::notice::danger(k, error.as_str()));
    } else if total_items == 0 {
        let note = if words.is_empty() {
            match s.search.scope {
                SearchScope::Space => "输入关键词搜索资料空间",
                SearchScope::Memory => "输入关键词搜索记忆与技能",
                _ => "没有找到",
            }
        } else if !s.ready {
            "后台未连接，暂时无法搜索"
        } else {
            "没有找到"
        };
        results = results.child(crate::view::empty_note(k, note));
    }

    col()
        .h_full()
        .w_full()
        .min_h(0.0)
        .pt(10.0)
        .px(12.0)
        .pb(12.0)
        .gap(6.0)
        .child(header)
        .child(filter_bar)
        .children(show_status_filter(s).then(|| status_filter(s, k)))
        .child(crate::view::parts::dialog_scroll(k, results))
}

fn show_status_filter(s: &State) -> bool {
    s.search.scope == SearchScope::Chat
        && (s.search.bot_status.is_some() || s.work_bots().any(|bot| bot_status(bot).is_some()))
}

fn status_filter(s: &State, k: &Kit) -> El {
    let mut strip = tabs::choices(k, "search-bot-status", "状态").self_start();
    for (status, key, title) in [
        (None, "search-status-all", tr("全部")),
        (
            Some(BotStatus::Waiting),
            "search-status-waiting",
            tr("等你处理"),
        ),
        (
            Some(BotStatus::Working),
            "search-status-working",
            tr("工作中"),
        ),
        (Some(BotStatus::Failed), "search-status-failed", tr("失败")),
    ] {
        strip = strip.child(tabs::choice_on(
            k,
            "search-bot-status",
            key,
            &title,
            s.search.bot_status == status,
            false,
            move |s| {
                s.search.bot_status = status;
                s.search.selected_index = 0;
                s.search.input.focused = true;
            },
        ));
    }
    strip
}

fn scope_tabs(s: &State, k: &Kit, counts: ScopeCounts) -> El {
    let sheet_w = 480.0_f32.min(island_dock::window_width(s) - 16.0);
    let iconic = sheet_w < 380.0;
    let strip_id = "search-scope-tabs";
    let mut strip = tabs::choices(k, strip_id, "搜索范围").self_start();
    for (scope, key, glyph, title) in scope_tab_entries(s, counts) {
        strip = strip.child(tabs::named(
            s,
            k,
            strip_id,
            key,
            &title,
            glyph,
            iconic,
            s.search.scope == scope,
            false,
            move |s: &mut State| {
                s.search.scope = scope;
                s.search.bot_status = None;
                s.search.selected_index = 0;
                s.search.input.focused = true;
            },
        ));
    }
    strip
}

fn section_header(title: &str, k: &Kit) -> El {
    row().w_full().pt(6.0).pb(2.0).px(8.0).child(
        text(title.to_owned())
            .font(font(k, 12.0, 600.0))
            .color(k.c.text_muted)
            .max_lines(1),
    )
}

fn render_item(s: &State, k: &Kit, item: SearchItem, selected: bool) -> El {
    match item {
        SearchItem::Bot { id, key } => {
            let Some(bot) = s.work_bots().find(|bot| bot["id"] == id.as_str()) else {
                return col().key(key);
            };
            let hidden = (bot["hidden"] == true).then(|| tr("已从侧边栏隐藏"));
            bot_row(s, bot, key, hidden.as_deref(), selected, k, move |s| {
                super::close(s);
                s.error = None;
                select_status_bot(s, &id);
            })
        }
        SearchItem::Widget { widget, key } => widget_row(widget, key, selected, k),
        SearchItem::Chat { hit, key } => {
            let Some(bot) = s.work_bots().find(|bot| bot["id"] == hit.bot_id.as_str()) else {
                return col().key(key);
            };
            chat_row(s, bot, hit, key, selected, k)
        }
        SearchItem::Space { hit, key } => space_row(hit, key, selected, k),
        SearchItem::Memory { hit, key } => memory_row(s, hit, key, selected, k),
    }
}

fn chat_row(s: &State, bot: &Value, hit: SearchHit, key: String, selected: bool, k: &Kit) -> El {
    let name = bot["name"].as_str().unwrap_or("Bot");
    let preview = collapse_preview(&hit.text);
    let mut description = col().grow(1.0).min_w(0.0).gap(3.0).child(
        text(name)
            .font(font(k, 13.0, 500.0))
            .color(k.c.text_base)
            .max_lines(1)
            .truncate(),
    );
    let label = if preview.is_empty() {
        name.to_owned()
    } else {
        let a11y = format!("{name} {preview}");
        description = description.child(
            text(preview)
                .font(font(k, 12.0, 400.0))
                .color(crate::theme::row_caption(k, selected))
                .wrap_anywhere()
                .max_lines(2),
        );
        a11y
    };
    crate::view::list_row::pressable(k, selected)
        .key(key)
        .label(label)
        .min_h(54.0)
        .child(crate::art::avatar(s, bot, 24.0, k.dark))
        .child(description)
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            jump_to_chat_hit(s, tx, &hit);
            crate::view::conversation::type_next(s, tx);
        })
}

fn bot_row(
    s: &State,
    bot: &Value,
    key: String,
    subtitle: Option<&str>,
    selected: bool,
    k: &Kit,
    press: impl Fn(&mut State) + 'static,
) -> El {
    let name = bot["name"].as_str().unwrap_or("Bot");
    let title = text(name)
        .font(font(k, 13.0, 500.0))
        .color(k.c.text_base)
        .max_lines(1);
    let description = match subtitle {
        Some(words) => crate::view::titled(k, title, words, crate::theme::row_caption(k, selected)),
        None => title.grow(1.0).min_w(0.0),
    };
    crate::view::list_row::pressable(k, selected)
        .key(key)
        .label(subtitle.map_or_else(|| name.to_owned(), |subtitle| format!("{name} {subtitle}")))
        .min_h(44.0)
        // An sm avatar is 24pt.
        .child(crate::art::avatar(s, bot, 24.0, k.dark))
        .child(description)
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            press(s);
            crate::view::conversation::type_next(s, tx);
        })
}

fn widget_row(widget: ResolvedWidget, key: String, selected: bool, k: &Kit) -> El {
    let lead = if !widget.emoji.is_empty() {
        row()
            .size(24.0, 24.0)
            .center()
            .child(text(widget.emoji.clone()).font(font(k, 15.0, 400.0)))
            .a11y_hidden()
    } else {
        let glyph = match widget.kind.as_deref().map(connector_widget::app) {
            Some("mail") => &super::icons::MAIL,
            Some("github") => &icons::GITHUB,
            Some("calendar") => &icons::CALENDAR_DAYS,
            _ => &icons::LAYOUT_DASHBOARD,
        };
        row()
            .size(24.0, 24.0)
            .center()
            .child(rune::icon(glyph, 16.0).color(k.c.icon_base))
            .a11y_hidden()
    };

    let title = text(widget.name.clone())
        .font(font(k, 13.0, 500.0))
        .color(k.c.text_base)
        .max_lines(1);
    let description = match widget.subtitle.as_deref() {
        Some(words) => crate::view::titled(k, title, words, crate::theme::row_caption(k, selected)),
        None => title.grow(1.0).min_w(0.0),
    };

    let label = widget.subtitle.as_deref().map_or_else(
        || widget.name.clone(),
        |sub| format!("{} {sub}", widget.name),
    );
    let id = widget.id;
    crate::view::list_row::pressable(k, selected)
        .key(key)
        .label(label)
        .min_h(44.0)
        .child(lead)
        .child(description)
        .on_press(move |s: &mut State| {
            super::close(s);
            island_dock::show(s, &id);
        })
}

fn space_row(hit: SpaceSearchHit, key: String, selected: bool, k: &Kit) -> El {
    let display_name = if !hit.name.is_empty() {
        hit.name.clone()
    } else {
        hit.path.rsplit('/').next().unwrap_or(&hit.path).to_owned()
    };
    let lead = space::marks::mark(&hit.kind, &display_name).el(24.0, k);
    let snippet = hit
        .snippet
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let shown_path = format_space_path(&hit.path);
    let subtitle = match snippet.map(collapse_preview).filter(|s| !s.is_empty()) {
        Some(snippet) => format!("{shown_path}\u{2003}{snippet}"),
        None => shown_path,
    };
    let mut description = col().grow(1.0).min_w(0.0).gap(3.0).child(
        text(display_name.clone())
            .font(font(k, 13.0, 500.0))
            .color(k.c.text_base)
            .max_lines(1)
            .truncate(),
    );
    if !subtitle.is_empty() {
        description = description.child(
            text(subtitle.clone())
                .font(font(k, 12.0, 400.0))
                .color(crate::theme::row_caption(k, selected))
                .wrap_anywhere()
                .max_lines(2),
        );
    }
    let target = hit.clone();
    crate::view::list_row::pressable(k, selected)
        .key(key)
        .label(format!("{display_name} {subtitle}"))
        .min_h(54.0)
        .child(lead)
        .child(description)
        .on_press(move |s: &mut State| open_space_hit(s, &target))
}

fn memory_row(s: &State, hit: MemorySearchHit, key: String, selected: bool, k: &Kit) -> El {
    let kind_label = memory_kind_label(&hit.kind);
    let bot = hit
        .bot
        .as_deref()
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .or_else(|| hit.bot_id.as_deref().and_then(|bot_id| bot_name(s, bot_id)));
    let raw_name = if hit.kind == "skill" {
        hit.name
            .strip_suffix(".md")
            .or_else(|| hit.name.strip_suffix(".MD"))
            .filter(|name| !name.is_empty())
            .unwrap_or(hit.name.as_str())
    } else {
        hit.name.as_str()
    };
    let base_name = if !raw_name.is_empty() {
        raw_name.to_owned()
    } else {
        kind_label.clone()
    };
    let title = match bot {
        Some(bot) if hit.kind != "shared_memory" => format!("{bot}\u{2003}{base_name}"),
        _ => base_name,
    };
    let glyph = match hit.kind.as_str() {
        "skill" => &icons::ZAP,
        "persona" => &icons::USER,
        "shared_memory" => &super::icons::USERS_GROUP,
        _ => &super::icons::FILE_TEXT,
    };
    let lead = row()
        .size(24.0, 24.0)
        .center()
        .child(rune::icon(glyph, 16.0).color(k.c.icon_base))
        .a11y_hidden();

    let badge = row()
        .px(6.0)
        .py(1.0)
        .radius(crate::theme::radius::PILL)
        .fill(crate::theme::well_fill(k))
        .child(
            text(kind_label.clone())
                .font(font(k, 12.0, 500.0))
                .color(crate::theme::row_caption(k, selected))
                .max_lines(1),
        );

    let top = row()
        .w_full()
        .center_y()
        .gap(6.0)
        .child(
            text(title.clone())
                .font(font(k, 13.0, 500.0))
                .color(k.c.text_base)
                .max_lines(1)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(badge);

    let snippet = hit
        .snippet
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let mut description = col().grow(1.0).min_w(0.0).gap(3.0).child(top);
    if let Some(snippet) = snippet {
        description = description.child(
            text(snippet.to_owned())
                .font(font(k, 12.0, 400.0))
                .color(crate::theme::row_caption(k, selected))
                .max_lines(2)
                .wrap_anywhere(),
        );
    }

    let a11y_label = match snippet {
        Some(snippet) => format!("{title} {kind_label} {snippet}"),
        None => format!("{title} {kind_label}"),
    };
    let target = hit.clone();
    crate::view::list_row::pressable(k, selected)
        .key(key)
        .label(a11y_label)
        .min_h(54.0)
        .child(lead)
        .child(description)
        .on_press(move |s: &mut State| open_memory_hit(s, &target))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{SearchRead, SearchResults, WidgetSearchHit};
    use crate::view::market::tests::tap;
    use rune::{Env, Ime, Key, KeyEvent, Mods, Runtime, TextEdit};
    use serde_json::json;

    fn press_key(rt: &mut Runtime<State>, key: Key) {
        rt.key(KeyEvent {
            key,
            mods: Mods::default(),
        });
        rt.frame(0.0);
    }

    fn unified_state() -> State {
        let mut state = State {
            fixture: true,
            ready: true,
            bots: vec![
                json!({"id": "visible", "name": "运维助手", "main": true}),
                json!({"id": "hidden", "name": "东京助手", "hidden": true}),
            ],
            islands: vec![
                json!({"id": "w-tokyo", "name": "东京行情", "emoji": "📈", "kind": null, "version": "1", "bot_id": "visible"}),
                json!({"id": "w-gh", "name": "东京 GitHub", "kind": "github"}),
            ],
            ..State::default()
        };
        state.backend_session = Some(17);
        state
    }

    fn seed_results(state: &mut State, query: &str) {
        state.open_search();
        state.search.input = TextEdit::new(query);
        state.search.input.focused = true;
        let read = SearchRead {
            session: 17,
            serial: state.search.serial,
            words: query.into(),
        };
        state.search.read = Some(read);
        let results = SearchResults {
            chat: vec![SearchHit {
                entry_id: 42,
                bot_id: "visible".into(),
                text: "东京部署记录".into(),
                from: "bot".into(),
                thread: None,
            }],
            space: vec![SpaceSearchHit {
                path: "mine/tokyo-notes.md".into(),
                name: "tokyo-notes.md".into(),
                kind: "file".into(),
                scope: "mine".into(),
                snippet: Some("东京机房笔记".into()),
            }],
            memory: vec![
                MemorySearchHit {
                    kind: "shared_memory".into(),
                    bot_id: None,
                    bot: None,
                    name: "共享记忆".into(),
                    path: "shared".into(),
                    snippet: Some("东京时间约定".into()),
                },
                MemorySearchHit {
                    kind: "skill".into(),
                    bot_id: Some("visible".into()),
                    bot: Some("运维助手".into()),
                    name: "deploy.md".into(),
                    path: "bots/visible/skills/deploy.md".into(),
                    snippet: Some("东京节点发布".into()),
                },
            ],
            widgets: vec![
                // Duplicate of local w-tokyo should be deduped.
                WidgetSearchHit {
                    id: "w-tokyo".into(),
                    name: "东京行情".into(),
                    emoji: Some("📈".into()),
                    kind: None,
                    bot_id: Some("visible".into()),
                },
            ],
        };
        state.search.hits = results.chat;
        state.search.space_hits = results.space;
        state.search.memory_hits = results.memory;
        state.search.widget_hits = results.widgets;
    }

    #[test]
    fn help_never_appears_in_name_matches_or_cached_chat_hits() {
        let mut s = unified_state();
        seed_results(&mut s, "东京");
        s.bots[0]["special"] = "cat".into();
        s.bots[0]["name"] = "东京客服".into();
        assert_eq!(names(&s).count(), 1);
        assert_eq!(names(&s).next().unwrap()["id"], "hidden");
        assert!(!s.search.hits.is_empty());
        assert_eq!(hits(&s).count(), 0);
    }

    #[test]
    fn search_dialog_autofocuses_and_includes_hidden_bots_without_filtering_the_sidebar() {
        let state = State {
            fixture: true,
            bots: vec![
                json!({"id": "visible", "name": "别的助手", "main": true}),
                json!({"id": "hidden", "name": "东京助手", "hidden": true}),
            ],
            ..State::default()
        };
        let mut rt = Runtime::new(
            state,
            crate::view::view,
            (1180.0, 800.0),
            Env::new(false, 1.0),
        );
        for _ in 0..4 {
            rt.frame(0.0);
        }
        tap(&mut rt, "sidebar-search");
        assert_eq!(rt.state.panel.as_deref(), Some("search"));
        assert!(rt.find("search-modal").is_some());
        rt.ime(Ime::Commit("东京".into()));
        rt.frame(0.0);
        assert_eq!(rt.state.search.input.text, "东京");
        assert!(rt.find("search-bot-visible").is_none());
        assert!(rt.find("bot-visible").is_some());
        tap(&mut rt, "search-bot-hidden");
        assert_eq!(rt.state.selected.as_deref(), Some("hidden"));
        assert!(rt.state.panel.is_none());
    }

    #[test]
    fn search_can_wrap_to_and_activate_an_offscreen_result() {
        let mut s = unified_state();
        s.islands.clear();
        s.bots.extend(
            (0..500).map(|i| json!({"id": format!("b{i}"), "name": format!("Result {i}")})),
        );
        s.open_search();
        let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
        rt.settle_all();
        rt.frame(0.);
        assert!(rt.find("search-bot-visible").is_some());
        assert!(rt.find("search-bot-b499").is_none());
        press_key(&mut rt, Key::Up);
        rt.settle_all();
        rt.frame(0.);
        assert!(rt.find("search-bot-b499").is_some());
        press_key(&mut rt, Key::Enter);
        assert_eq!(rt.state.selected.as_deref(), Some("b499"));
    }

    #[test]
    fn chat_status_filter_combines_with_names_and_resets_on_scope_switch() {
        let mut state = unified_state();
        seed_results(&mut state, "东京");
        let bot = state
            .bots
            .iter_mut()
            .find(|bot| bot["id"] == "hidden")
            .unwrap();
        bot["working"] = true.into();
        let mut rt = Runtime::new(
            state,
            crate::view::view,
            (1180.0, 800.0),
            Env::new(false, 1.0),
        );
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("search-bot-status").is_none());
        tap(&mut rt, "search-scope-chat");
        tap(&mut rt, "search-status-working");
        assert!(rt.find("search-bot-hidden").is_some());
        assert!(rt.find("search-hit-42").is_none());
        let count = genmubot_client_core::i18n::t("{0} 个 Bot 在工作", &["1"]);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(&count))
        );
        tap(&mut rt, "search-status-waiting");
        assert!(rt.find("search-bot-hidden").is_none());
        tap(&mut rt, "search-scope-all");
        assert!(rt.state.search.bot_status.is_none());
        assert!(rt.find("search-hit-42").is_some());
    }

    #[test]
    fn search_scope_tabs_filter_categories_cleanly() {
        let mut state = unified_state();
        seed_results(&mut state, "东京");
        let mut rt = Runtime::new(
            state,
            crate::view::view,
            (1180.0, 800.0),
            Env::new(false, 1.0),
        );
        rt.settle_all();
        rt.frame(0.0);

        // All shows every category.
        assert!(rt.find("search-bot-hidden").is_some());
        assert!(rt.find("search-widget-w-tokyo").is_some());
        assert!(rt.find("search-hit-42").is_some());
        assert!(rt.find("search-space-mine/tokyo-notes.md").is_some());
        assert!(rt.find("search-memory-shared").is_some());

        // Chat shows bots + chat hits only.
        tap(&mut rt, "search-scope-chat");
        assert_eq!(rt.state.search.scope, SearchScope::Chat);
        assert!(rt.find("search-bot-hidden").is_some());
        assert!(rt.find("search-hit-42").is_some());
        assert!(rt.find("search-widget-w-tokyo").is_none());
        assert!(rt.find("search-space-mine/tokyo-notes.md").is_none());
        assert!(rt.find("search-memory-shared").is_none());

        // Space shows space hits only.
        tap(&mut rt, "search-scope-space");
        assert_eq!(rt.state.search.scope, SearchScope::Space);
        assert!(rt.find("search-space-mine/tokyo-notes.md").is_some());
        assert!(rt.find("search-bot-hidden").is_none());
        assert!(rt.find("search-hit-42").is_none());

        // Memory shows memory & skill hits only.
        tap(&mut rt, "search-scope-memory");
        assert_eq!(rt.state.search.scope, SearchScope::Memory);
        assert!(rt.find("search-memory-shared").is_some());
        assert!(
            rt.find("search-memory-bots/visible/skills/deploy.md")
                .is_some()
        );
        assert!(rt.find("search-space-mine/tokyo-notes.md").is_none());

        // Widgets shows widgets only.
        tap(&mut rt, "search-scope-widgets");
        assert_eq!(rt.state.search.scope, SearchScope::Widgets);
        assert!(rt.find("search-widget-w-tokyo").is_some());
        assert!(rt.find("search-memory-shared").is_none());

        // Back to All.
        tap(&mut rt, "search-scope-all");
        assert_eq!(rt.state.search.scope, SearchScope::All);
        assert!(rt.find("search-bot-hidden").is_some());
        assert!(rt.find("search-space-mine/tokyo-notes.md").is_some());
    }

    #[test]
    fn instant_local_widget_match_filters_github_and_opens_widget() {
        let state = unified_state();
        let mut rt = Runtime::new(
            state,
            crate::view::view,
            (1180.0, 800.0),
            Env::new(false, 1.0),
        );
        rt.settle_all();
        rt.frame(0.0);

        tap(&mut rt, "sidebar-search");
        rt.ime(Ime::Commit("东京".into()));
        rt.frame(0.0);

        // Zero network latency: local widget appears immediately, non-dev GitHub is excluded.
        assert!(rt.find("search-widget-w-tokyo").is_some());
        assert!(rt.find("search-widget-w-gh").is_none());

        // Clicking closes search and opens the widget in the dock.
        tap(&mut rt, "search-widget-w-tokyo");
        assert!(rt.state.panel.is_none());
        assert!(island_dock::is_shown(&rt.state, "w-tokyo"));
    }

    #[test]
    fn space_and_memory_hits_navigate_into_space() {
        let mut state = unified_state();
        seed_results(&mut state, "东京");
        let mut rt = Runtime::new(
            state,
            crate::view::view,
            (1180.0, 800.0),
            Env::new(false, 1.0),
        );
        rt.settle_all();
        rt.frame(0.0);

        // Clicking a space hit closes search, opens Space, and targets that file.
        tap(&mut rt, "search-space-mine/tokyo-notes.md");
        assert!(rt.state.panel.is_none());
        assert!(island_dock::is_shown(&rt.state, space::BOOKMARK));
        assert_eq!(rt.state.space.folder(), "mine");
        assert_eq!(rt.state.space.going(), Some("mine/tokyo-notes.md"));

        // Reopen and click shared memory hit -> opens Space card on "shared".
        rt.update(|s, _| seed_results(s, "东京"));
        rt.settle_all();
        rt.frame(0.0);
        tap(&mut rt, "search-memory-shared");
        assert_eq!(rt.state.panel.as_deref(), Some(space::CARD));
        assert_eq!(rt.state.space_shown().as_deref(), Some("shared"));

        // Reopen and click skill hit -> opens Space card on skill page.
        rt.update(|s, _| seed_results(s, "东京"));
        rt.settle_all();
        rt.frame(0.0);
        tap(&mut rt, "search-memory-bots/visible/skills/deploy.md");
        assert_eq!(rt.state.panel.as_deref(), Some(space::CARD));
        assert_eq!(
            rt.state.space_shown().as_deref(),
            Some("bots/visible/skills/deploy.md")
        );
    }

    #[test]
    fn keyboard_arrows_and_enter_select_and_activate_results() {
        let mut state = unified_state();
        seed_results(&mut state, "东京");
        let mut rt = Runtime::new(
            state,
            crate::view::view,
            (1180.0, 800.0),
            Env::new(false, 1.0),
        );
        rt.settle_all();
        rt.frame(0.0);

        // Order in All: 0 = Bot(hidden), 1 = Widget(w-tokyo), 2 = Chat(42), 3 = Space, 4 = Memory(shared), 5 = Memory(skill).
        assert_eq!(rt.state.search.selected_index, 0);
        press_key(&mut rt, Key::Down);
        assert_eq!(rt.state.search.selected_index, 1);
        press_key(&mut rt, Key::Down);
        assert_eq!(rt.state.search.selected_index, 2);
        press_key(&mut rt, Key::Up);
        assert_eq!(rt.state.search.selected_index, 1);

        // Enter activates index 1 -> Widget(w-tokyo).
        press_key(&mut rt, Key::Enter);
        assert!(rt.state.panel.is_none());
        assert!(island_dock::is_shown(&rt.state, "w-tokyo"));
    }

    #[test]
    fn company_space_hit_navigates_to_files_without_company_prefix() {
        let mut state = unified_state();
        seed_results(&mut state, "东京");
        state.search.space_hits.push(SpaceSearchHit {
            path: "files/HR/handbook.md".into(),
            name: "handbook.md".into(),
            kind: "file".into(),
            scope: "company".into(),
            snippet: Some("东京员工手册".into()),
        });
        let mut rt = Runtime::new(
            state,
            crate::view::view,
            (1180.0, 800.0),
            Env::new(false, 1.0),
        );
        rt.settle_all();
        rt.frame(0.0);

        tap(&mut rt, "search-space-files/HR/handbook.md");
        assert!(rt.state.panel.is_none());
        assert!(island_dock::is_shown(&rt.state, space::BOOKMARK));
        assert_eq!(rt.state.space.folder(), "files/HR");
        assert_eq!(rt.state.space.going(), Some("files/HR/handbook.md"));
    }

    #[test]
    fn ime_preedit_blocks_arrows_and_enter_in_search() {
        let mut state = unified_state();
        seed_results(&mut state, "东京");
        let mut rt = Runtime::new(
            state,
            crate::view::view,
            (1180.0, 800.0),
            Env::new(false, 1.0),
        );
        rt.settle_all();
        rt.frame(0.0);

        rt.ime(Ime::Preedit("dongjing".into(), Some((0, 8)), Vec::new()));
        rt.frame(0.0);
        assert!(rt.state.search.input.preedit().is_some());

        press_key(&mut rt, Key::Down);
        assert_eq!(rt.state.search.selected_index, 0);
        press_key(&mut rt, Key::Up);
        assert_eq!(rt.state.search.selected_index, 0);
        press_key(&mut rt, Key::Enter);
        assert_eq!(rt.state.panel.as_deref(), Some("search"));
        assert_eq!(rt.state.search.input.text, "东京");
    }

    #[test]
    fn clicking_scope_tab_keeps_input_focused_for_keyboard_navigation() {
        let mut state = unified_state();
        seed_results(&mut state, "东京");
        let mut rt = Runtime::new(
            state,
            crate::view::view,
            (1180.0, 800.0),
            Env::new(false, 1.0),
        );
        rt.settle_all();
        rt.frame(0.0);

        tap(&mut rt, "search-scope-chat");
        assert_eq!(rt.state.search.scope, SearchScope::Chat);
        assert!(rt.state.search.input.focused);

        press_key(&mut rt, Key::Down);
        assert_eq!(rt.state.search.selected_index, 1);
    }

    #[test]
    fn stale_server_widget_not_in_islands_is_skipped_and_names_trims_whitespace() {
        let mut state = unified_state();
        seed_results(&mut state, "东京");
        state.search.input = TextEdit::new(" 东京 ");
        state.search.input.focused = true;
        state.search.widget_hits.push(WidgetSearchHit {
            id: "w-stale-gone".into(),
            name: "东京幽灵挂件".into(),
            emoji: Some("👻".into()),
            kind: None,
            bot_id: Some("visible".into()),
        });
        let mut rt = Runtime::new(
            state,
            crate::view::view,
            (1180.0, 800.0),
            Env::new(false, 1.0),
        );
        rt.settle_all();
        rt.frame(0.0);

        assert!(rt.find("search-bot-hidden").is_some());
        assert!(rt.find("search-widget-w-tokyo").is_some());
        assert!(rt.find("search-widget-w-stale-gone").is_none());
    }

    #[test]
    fn height_stays_single_row_for_named_scope_tabs_on_narrow_width() {
        let mut state = unified_state();
        seed_results(&mut state, "东京");
        let k = Kit::neutral(false);
        let wide = height(&state, &k, 600.0);
        let narrow = height(&state, &k, 220.0);
        assert_eq!(narrow, wide);
    }

    #[test]
    fn chat_and_space_rows_stack_previews_and_jump_in_place_without_reloading_open_chat() {
        let mut state = unified_state();
        state.selected = Some("visible".into());
        state.chat_view = 9;
        state.composer = TextEdit::new("keep my draft");
        state.replace_messages(vec![json!({
            "id": 42,
            "entry": 42,
            "role": "assistant",
            "text": "First line\n\n   Second line with details"
        })]);
        seed_results(&mut state, "First");
        state.search.hits[0].text = "First line\n\n   Second line with details".into();
        state.search.space_hits[0].snippet = Some("Line A\n   Line B".into());

        let mut rt = Runtime::new(
            state,
            crate::view::view,
            (1180.0, 800.0),
            Env::new(false, 1.0),
        );
        rt.settle_all();
        rt.frame(0.0);

        let elements = rt.elements();
        let find_text = |needle: &str| {
            elements
                .iter()
                .find(|e| e.text.as_deref() == Some(needle))
                .unwrap_or_else(|| panic!("missing text {needle:?}"))
                .rect
        };
        let chat_preview = find_text("First line Second line with details");
        let chat_row_rect = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("search-hit-42"))
            .unwrap()
            .rect;
        assert!(
            chat_preview[1] > chat_row_rect[1] + 16.0,
            "chat preview should stack below title"
        );
        let space_title = find_text("tokyo-notes.md");
        let space_preview = elements
            .iter()
            .find(|e| {
                e.text
                    .as_deref()
                    .is_some_and(|t| t.contains("Line A Line B"))
            })
            .expect("collapsed space preview")
            .rect;
        assert!(
            space_preview[1] >= space_title[1] + space_title[3] - 1.0,
            "space preview should stack below title"
        );

        // Activating a loaded chat hit scrolls in place without reloading or wiping the draft.
        tap(&mut rt, "search-hit-42");
        assert!(rt.state.panel.is_none());
        assert_eq!(rt.state.chat_view, 9);
        assert_eq!(rt.state.messages.len(), 1);
        assert!(rt.state.search.location.is_none());
        assert_eq!(rt.state.search.highlight.map(|(id, _)| id), Some(42));
        assert_eq!(rt.state.composer.text, "keep my draft");
        assert!(rt.state.actions.is_empty());
    }
}
