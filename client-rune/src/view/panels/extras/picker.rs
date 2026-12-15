//! One model per row. Resolve history against this Bot's current catalogue only.
use super::{MODEL_SEARCH, Menu, State, models, tr};
use crate::{
    theme::{self, FocusHalo as _, font},
    view::{
        icon_key::{Look, icon_key_tx},
        icons,
        menu::line,
        panels::{self, providers::brands},
    },
};
use rune::{El, col, icon, row, text};
use rune_kit::Kit;
use serde_json::Value;

pub(super) const ROW: f32 = 36.0;

pub(super) struct Choice<'a> {
    pub group: &'a Value,
    pub item: &'a Value,
    pub recent: Option<&'a models::RecentModel>,
    pub active: bool,
}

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

impl Choice<'_> {
    pub fn name(&self) -> &str {
        self.item["name"].as_str().unwrap_or_default()
    }

    fn follows(&self) -> bool {
        self.item["id"].is_null() && self.item["preferred_id"].is_string()
    }

    pub fn label(&self) -> String {
        if self.follows() {
            format!("{} · {}", tr("使用首选"), self.name())
        } else {
            self.name().to_owned()
        }
    }

    fn matches(&self, query: &str) -> bool {
        query.is_empty()
            || source(self.group).to_lowercase().contains(query)
            || source_name(self.group).to_lowercase().contains(query)
            || if self.follows() {
                tr("使用首选").to_lowercase().contains(query)
            } else {
                self.name().to_lowercase().contains(query)
                    || models::resolved_id(self.item)
                        .is_some_and(|id| id.to_lowercase().contains(query))
            }
    }

    pub fn row(
        &self,
        k: &Kit,
        checked: bool,
        header: Option<(&str, Option<&str>)>,
        disabled: bool,
        recent: bool,
    ) -> El {
        let mid = self.item["id"].as_str().unwrap_or("default");
        let key = format!("model-{}-{mid}", source_key(self.group));
        let provider = source_name(self.group);
        let Some((computer, mode)) = header else {
            let label = format!("{} · {provider}", self.label());
            // Keep the action distinct from the concrete model directly below it.
            let (name, detail) = if recent {
                (self.label(), Some(provider))
            } else if self.follows() {
                (tr("使用首选"), Some(self.name()))
            } else {
                (self.name().to_owned(), None)
            };
            let detail = detail.map(|value| {
                text(value.to_owned())
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.text_muted)
                    .truncate()
                    .max_w(if recent { 88.0 } else { 145.0 })
            });
            return line(
                k,
                key,
                name,
                recent.then(|| brands::mark_at(source(self.group), k, 16.0)),
                detail,
                false,
                Some(checked),
                false,
            )
            .label(label.clone())
            .help(label)
            .role("radio")
            .h(ROW);
        };
        let logo = brands::mark_at(source(self.group), k, 20.0);
        let name = self.name();
        let mut detail = provider.to_owned();
        if self.follows() {
            detail.push_str(&format!(" · {}", tr("使用首选")));
        }
        if !computer.is_empty() {
            detail.push_str(&format!(" · {computer}"));
        }
        let mut header = row()
            .key(key)
            .role("radio")
            .label(format!("{name} · {detail}"))
            .checked(checked)
            .focusable(true)
            .focus_halo(k, theme::radius::MD)
            .w_full()
            .h(48.0)
            .center_y()
            .gap(8.0)
            .px(8.0)
            .radius(theme::radius::MD)
            .hover(theme::hover_fill(k))
            .child(logo)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(1.0)
                    .child(
                        text(name.to_owned())
                            .truncate()
                            .font(font(k, 14.0, 600.0))
                            .color(k.c.text_base),
                    )
                    .child(
                        text(detail)
                            .truncate()
                            .font(font(k, 12.0, 400.0))
                            .color(k.c.text_muted),
                    ),
            );
        if let Some(mode) = mode {
            let caption = tr(mode);
            let toggle = theme::raise(
                k,
                row()
                    .key("model-mode")
                    .role("button")
                    .label(caption.clone())
                    .h(28.0)
                    .max_w(120.0)
                    .px(8.0)
                    .gap(4.0)
                    .center_y()
                    .radius(theme::radius::PILL)
                    .hover(theme::hover_fill(k))
                    .focus_halo(k, theme::radius::PILL)
                    .focusable(!disabled)
                    .disabled(disabled)
                    .child(
                        text(caption)
                            .font(font(k, 12.0, 500.0))
                            .truncate()
                            .min_w(0.0)
                            .shrink()
                            .color(k.c.text_accent),
                    )
                    .child(icon(&icons::CHEVRON_DOWN, 14.0).color(k.c.icon_accent)),
            )
            .on_press(|s: &mut State| s.model_menu.mode = true);
            header = header.child(toggle);
        } else if checked {
            header = header.child(icon(&icons::CHECK, 16.0).color(k.c.icon_accent));
        }
        if checked {
            header = theme::chosen(k, header);
        }
        header
    }
}

pub(super) fn node_name(s: &State, bot: &Value) -> String {
    let node = bot["computer"].as_str();
    node.map_or_else(
        || tr("主服务器"),
        |id| {
            s.panel_cache
                .get("/computers")
                .and_then(|data| data["computers"].as_array())
                .and_then(|computers| computers.iter().find(|c| c["id"] == id))
                .and_then(|c| c["name"].as_str())
                .unwrap_or(id)
                .to_owned()
        },
    )
}

pub(super) fn scope(k: &Kit, shared: bool, computer: String, save: Option<El>) -> El {
    let (icon_id, caption) = if shared {
        (&icons::USERS, "所有成员")
    } else {
        (&icons::REPLY, "仅当前对话")
    };
    let scope = row()
        .w_full()
        .h(32.0)
        .center_y()
        .gap(5.0)
        .px(8.0)
        .child(icon(icon_id, 14.0).color(k.c.text_muted))
        .child(
            text(tr(caption))
                .key("model-scope")
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .truncate()
                .min_w(0.0)
                .grow(1.0),
        );
    let detail = save.unwrap_or_else(|| {
        row()
            .center_y()
            .gap(4.0)
            .max_w(142.0)
            .child(icon(&panels::icons::SERVER, 14.0).color(k.c.text_muted))
            .child(
                text(computer)
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.text_muted)
                    .truncate()
                    .min_w(0.0)
                    .shrink(),
            )
    });
    col()
        .w_full()
        .gap(3.0)
        .child(rune::el().h(1.0).w_full().fill(theme::separator(k)))
        .child(scope.child(detail))
}

// Following the preferred model is an action, not another model in the count.
fn model_count(rows: &[Value]) -> usize {
    let concrete = rows.iter().filter(|row| row["id"].is_string()).count();
    concrete.max(usize::from(!rows.is_empty()))
}

pub(super) struct Choices<'a> {
    items: Vec<Choice<'a>>,
    recent: Vec<usize>,
    count: usize,
}

impl<'a> Choices<'a> {
    pub fn new(
        groups: &'a [Value],
        bot: &Value,
        current: &Value,
        history: &[&'a models::RecentModel],
    ) -> Self {
        let mut items = Vec::new();
        let mut recent = Vec::new();
        let mut count = 0;
        for group in groups.iter().filter(|g| g["unavailable"].is_null()) {
            let Some(rows) = group["rows"].as_array() else {
                continue;
            };
            let same = models::same_source(bot, group) && current["unavailable"] != true;
            count += model_count(rows);
            for item in rows {
                let active = same && item["id"] == current["id"];
                let rank = history.iter().position(|entry| {
                    entry.matches(group, item) && entry.follow == item["id"].is_null()
                });
                let last = rank.map(|i| history[i]);
                if let Some(rank) = rank.filter(|_| !active) {
                    recent.push((rank, items.len()));
                }
                items.push(Choice {
                    group,
                    item,
                    recent: last,
                    active,
                });
            }
        }
        recent.sort_unstable();
        Self {
            items,
            count,
            recent: recent.into_iter().take(3).map(|(_, i)| i).collect(),
        }
    }

    pub fn active(&self) -> Option<&Choice<'a>> {
        self.items.iter().find(|choice| choice.active)
    }

    pub fn long(&self) -> bool {
        self.count > 7
    }

    pub fn quick(&self) -> bool {
        self.long() && !self.recent.is_empty() && self.active().is_some()
    }

    pub fn filter<'b>(&self, s: &'b State) -> Option<&'b str> {
        s.model_menu.filter.as_deref().filter(|key| {
            self.long()
                && self
                    .items
                    .iter()
                    .any(|choice| source_key(choice.group) == *key)
        })
    }

    fn multiple(&self) -> bool {
        self.items
            .first()
            .zip(self.items.last())
            .is_some_and(|(a, b)| !std::ptr::eq(a.group, b.group))
    }

    pub fn list(
        &self,
        s: &State,
        k: &Kit,
        groups: &[Value],
        header: bool,
        query: &str,
        option: impl Fn(&Choice) -> El,
    ) -> (El, usize) {
        let mut list = col()
            .key("model-list")
            .role("radiogroup")
            .label(tr("模型"))
            .w_full()
            .instant_changes();
        let filter = self.filter(s);
        let mut rows = 0;
        let quick = self.quick() && !s.model_menu.all;
        let directory = self.long() && self.multiple() && !s.model_menu.all && query.is_empty();
        if quick {
            list = list.child(super::heading(k, "最近使用", None).px(8.0).h(ROW));
            rows += 1;
            for at in &self.recent {
                list = list.child(option(&self.items[*at]));
                rows += 1;
            }
            if !directory {
                return (list, rows);
            }
            list = list.child(super::heading(k, "模型供应商", None).px(8.0).h(ROW));
            rows += 1;
        }
        // Groups are already contiguous in the catalogue. Avoid rebuilding a
        // second index (or a menu row for every model) on large installations.
        for items in self.items.chunk_by(|a, b| std::ptr::eq(a.group, b.group)) {
            let group = items[0].group;
            let key = source_key(group);
            if filter.is_some_and(|id| key != id) {
                continue;
            }
            let group_key = format!("model-group-{key}");
            let logo = brands::mark(source(group), k);
            let name = source_name(group).to_owned();
            if directory {
                let count = group["rows"].as_array().map_or(0, |rows| model_count(rows));
                let detail = row()
                    .center_y()
                    .gap(6.0)
                    .child(
                        text(count.to_string())
                            .color(k.c.text_muted)
                            .font(font(k, 12.0, 400.0)),
                    )
                    .child(icon(&icons::CHEVRON_RIGHT, 14.0).color(k.c.text_muted));
                list = list.child(
                    line(
                        k,
                        group_key,
                        name,
                        Some(logo),
                        Some(detail),
                        false,
                        None,
                        false,
                    )
                    .role("button")
                    .h(ROW)
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                        s.model_menu.filter = Some(key.clone());
                        s.model_menu.all = true;
                        tx.scroll_to_instant("model-list", 0.0, 0.0);
                    }),
                );
                rows += 1;
                continue;
            }
            let mut visible = items
                .iter()
                .filter(|item| !(header && item.active) && item.matches(query))
                .peekable();
            if visible.peek().is_none() {
                continue;
            }
            if self.multiple() || !header {
                list = list.child(
                    row()
                        .key(group_key)
                        .role("heading")
                        .label(name.clone())
                        .center_y()
                        .gap(8.0)
                        .px(8.0)
                        .w_full()
                        .h(ROW)
                        .child(logo)
                        .child(
                            text(name)
                                .font(font(k, 13.0, 600.0))
                                .color(k.c.text_muted)
                                .truncate()
                                .grow(1.0)
                                .min_w(0.0),
                        ),
                );
                rows += 1;
            }
            for item in visible {
                list = list.child(option(item));
                rows += 1;
            }
        }
        if query.is_empty() && filter.is_none() {
            for group in groups {
                let Some(reason) = group["unavailable"].as_str() else {
                    continue;
                };
                let key = source(group);
                list = list.child(
                    line(
                        k,
                        format!("model-source-{key}"),
                        source_name(group).to_owned(),
                        Some(brands::mark(key, k)),
                        None,
                        false,
                        None,
                        false,
                    )
                    .h(ROW)
                    .role("button")
                    .disabled(true)
                    .opacity(0.45)
                    .help(genmubot_client_core::i18n::t_server(reason)),
                );
                rows += 1;
            }
        }
        (list, rows)
    }

    pub fn toolbar(&self, s: &State, k: &Kit) -> Option<El> {
        if !self.long() {
            return None;
        }
        let filter = self.filter(s);
        let mut bar = row()
            .h(panels::TOOLBAR + 8.0)
            .w_full()
            .padding(4.0)
            .gap(4.0)
            .center_y();
        if self.quick() && !s.model_menu.all {
            bar = bar
                .child(
                    line(
                        k,
                        "model-all",
                        format!("{}  {}", tr("全部模型"), self.count),
                        Some(icon(&icons::GRID2_X2, 16.0).color(k.c.text_muted)),
                        Some(icon(&icons::CHEVRON_RIGHT, 14.0).color(k.c.text_muted)),
                        false,
                        None,
                        false,
                    )
                    .role("button")
                    .min_w(0.0)
                    .shrink()
                    .on_press(|s: &mut State, tx: &mut rune::Tx| {
                        s.model_menu.all = true;
                        tx.scroll_to_instant("model-list", 0.0, 0.0);
                    }),
                )
                .child(icon_key_tx(
                    "model-search",
                    tr("搜索"),
                    &icons::SEARCH,
                    28.0,
                    k,
                    Look::secondary(),
                    |s, tx| {
                        tx.scroll_to_instant("model-list", 0.0, 0.0);
                        s.model_menu.all = true;
                        s.edits
                            .entry(MODEL_SEARCH.to_owned())
                            .or_insert_with(|| rune::TextEdit::new(""))
                            .focused = true;
                    },
                ));
        } else {
            if self.quick() || filter.is_some() || (self.multiple() && s.model_menu.all) {
                bar = bar.child(icon_key_tx(
                    "model-back",
                    tr("返回"),
                    &icons::ARROW_LEFT,
                    28.0,
                    k,
                    Look::secondary(),
                    |s, tx| {
                        tx.scroll_to_instant("model-list", 0.0, 0.0);
                        s.edits.remove(MODEL_SEARCH);
                        s.model_menu.filter = None;
                        s.model_menu.all = false;
                    },
                ));
            }
            let placeholder = self
                .items
                .iter()
                .find(|choice| filter.is_some_and(|id| source_key(choice.group) == id))
                .map_or("搜索模型", |choice| source_name(choice.group));
            let search =
                panels::search_well_with(s, k, MODEL_SEARCH, placeholder, Vec::new(), |input| {
                    input.on_change(|_: &mut State, tx| {
                        tx.scroll_to_instant("model-list", 0.0, 0.0);
                        tx.instant();
                    })
                });
            bar = bar.child(search.grow(1.0).min_w(0.0));
        }
        if self.multiple() && !self.quick() && !s.model_menu.all {
            bar = bar.child(icon_key_tx(
                "model-all",
                tr("全部模型"),
                &icons::GRID2_X2,
                28.0,
                k,
                Look::secondary(),
                |s, tx| {
                    tx.scroll_to_instant("model-list", 0.0, 0.0);
                    s.model_menu.all = true;
                },
            ));
        }
        Some(bar)
    }
}

pub(super) fn mode_header(k: &Kit, choice: &Choice) -> Menu {
    Menu::new(296.0).gap(4.0).raw(
        line(
            k,
            "model-mode-back",
            choice.name().to_owned(),
            Some(icon(&icons::ARROW_LEFT, 16.0).color(k.c.text_muted)),
            None,
            false,
            None,
            false,
        )
        .h(ROW)
        .role("button")
        .on_press(|s: &mut State| s.model_menu.mode = false),
        288.0,
        ROW,
    )
}
