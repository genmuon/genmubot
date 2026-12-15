//! One model per row. Resolve history against this Bot's current catalogue only.
use super::{MODEL_SEARCH, Menu, State, models, select_model, tr};
use crate::{
    theme::{self, FocusHalo as _, font},
    view::{
        icon_key::{Look, icon_key},
        icons,
        menu::line,
        panels::{self, providers::brands},
        parts::scrollbar,
    },
};
use rune::{El, col, icon, row, text};
use rune_kit::Kit;
use serde_json::{Value, json};

pub(super) const ROW: f32 = 36.0;

pub(super) struct Choice<'a> {
    pub group: &'a Value,
    pub item: &'a Value,
    pub alternative: Option<&'a Value>,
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

    fn matches(&self, query: &str) -> bool {
        query.is_empty()
            || [
                self.name(),
                models::resolved_id(self.item).unwrap_or_default(),
                source(self.group),
                source_name(self.group),
            ]
            .iter()
            .any(|text| text.to_lowercase().contains(query))
    }

    pub fn row(
        &self,
        k: &Kit,
        checked: bool,
        header: Option<(&str, Option<&str>)>,
        disabled: bool,
    ) -> El {
        let mid = self.item["id"].as_str().unwrap_or("default");
        let key = format!("model-{}-{mid}", source_key(self.group));
        let provider = source_name(self.group);
        let fallback = tr("默认");
        let (name, vendor) = if self.item["id"].is_null() && self.name() == fallback {
            (provider, fallback.as_str())
        } else {
            (self.name(), provider)
        };
        let label = format!("{name} · {vendor}");
        let logo = brands::mark_at(
            source(self.group),
            k,
            if header.is_some() { 20.0 } else { 16.0 },
        );
        let Some((computer, mode)) = header else {
            let detail = text(vendor.to_owned())
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .truncate()
                .max_w(88.0);
            return line(
                k,
                key,
                name.to_owned(),
                Some(logo),
                Some(detail),
                false,
                Some(checked),
                false,
            )
            .label(label.clone())
            .help(label)
            .role("radio")
            .h(ROW);
        };
        let detail = if computer.is_empty() {
            vendor.to_owned()
        } else {
            format!("{vendor} · {computer}")
        };
        let mut header = row()
            .key(key)
            .role("radio")
            .label(format!("{name} · {detail}"))
            .checked(checked)
            .focusable(true)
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
        theme::focus_ring(k, header, theme::radius::MD)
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

pub(super) struct Choices<'a> {
    items: Vec<Choice<'a>>,
    recent: Vec<usize>,
    pub count: usize,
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
        for group in groups.iter().filter(|g| g["unavailable"].is_null()) {
            let Some(rows) = group["rows"].as_array() else {
                continue;
            };
            let same = models::same_source(bot, group) && current["unavailable"] != true;
            let lead = rows
                .first()
                .filter(|item| item["id"].is_null() && item["preferred_id"].is_string());
            let pinned =
                lead.and_then(|lead| rows.iter().find(|row| row["id"] == lead["preferred_id"]));
            for item in rows {
                if lead.is_some_and(|lead| item["id"] == lead["preferred_id"]) {
                    continue;
                }
                let mut alternative = if item["id"].is_null() { pinned } else { None };
                let active = same
                    && (item["id"] == current["id"]
                        || alternative.is_some_and(|pin| pin["id"] == current["id"]));
                let rank = history.iter().position(|entry| entry.matches(group, item));
                let last = rank.map(|i| history[i]);
                let mut item = item;
                let use_pin = if active {
                    current["id"].is_string()
                } else {
                    last.is_some_and(|entry| !entry.follow)
                };
                if use_pin && let Some(pin) = alternative.as_mut() {
                    std::mem::swap(&mut item, pin);
                }
                if let Some(rank) = rank.filter(|_| !active) {
                    recent.push((rank, items.len()));
                }
                items.push(Choice {
                    group,
                    item,
                    alternative,
                    recent: last,
                    active,
                });
            }
        }
        recent.sort_unstable();
        let count = items.len();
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
        if self.quick() && !s.model_menu.all {
            for at in &self.recent {
                list = list.child(option(&self.items[*at]));
            }
            return (list, self.recent.len());
        }
        let filter = self.filter(s);
        let mut rows = 0;
        for item in self.items.iter().filter(|choice| {
            !(header && choice.active)
                && filter.is_none_or(|key| source_key(choice.group) == key)
                && choice.matches(query)
        }) {
            list = list.child(option(item));
            rows += 1;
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
                    .on_press(|s: &mut State| s.model_menu.all = true),
                )
                .child(icon_key(
                    "model-search",
                    tr("搜索"),
                    &icons::SEARCH,
                    28.0,
                    k,
                    Look::secondary(),
                    |s| {
                        s.model_menu.all = true;
                        s.edits
                            .entry(MODEL_SEARCH.to_owned())
                            .or_insert_with(|| rune::TextEdit::new(""))
                            .focused = true;
                    },
                ));
        } else {
            if self.quick() || filter.is_some() {
                bar = bar.child(icon_key(
                    "model-back",
                    tr("返回"),
                    &icons::ARROW_LEFT,
                    28.0,
                    k,
                    Look::secondary(),
                    |s| {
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
        if self.items.first().is_some_and(|first| {
            self.items
                .iter()
                .any(|item| !std::ptr::eq(item.group, first.group))
        }) {
            let look = if filter.is_some() {
                Look::accent()
            } else {
                Look::secondary()
            };
            bar = bar.child(icon_key(
                "model-filters",
                tr("模型供应商"),
                &icons::FILTER,
                28.0,
                k,
                look,
                |s| s.model_menu.sources = true,
            ));
        }
        Some(bar)
    }
}

pub(super) fn sources(
    s: &State,
    k: &Kit,
    groups: &[Value],
    count: usize,
    menu: Menu,
    room: f32,
) -> Menu {
    let filter = s.model_menu.filter.as_deref();
    let back = line(
        k,
        "model-filters-back",
        tr("模型供应商"),
        Some(icon(&icons::ARROW_LEFT, 16.0).color(k.c.text_muted)),
        None,
        false,
        None,
        false,
    )
    .role("button")
    .h(ROW)
    .on_press(|s: &mut State| s.model_menu.sources = false);
    let change = |s: &mut State, source: Option<String>| {
        s.model_menu.sources = false;
        s.model_menu.all = true;
        s.model_menu.filter = source;
    };
    let mut list = col().key("model-source-list").w_full().child(
        line(
            k,
            "model-source-all",
            format!("{}  {count}", tr("全部模型")),
            Some(icon(&icons::GRID2_X2, 16.0).color(k.c.text_muted)),
            None,
            false,
            Some(filter.is_none()),
            false,
        )
        .h(ROW)
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            change(s, None);
            tx.scroll_to_instant("model-list", 0.0, 0.0);
        }),
    );
    let mut rows = 1;
    for g in groups.iter().filter(|g| {
        g["unavailable"].is_null() && g["rows"].as_array().is_some_and(|items| !items.is_empty())
    }) {
        let key = source_key(g);
        list = list.child(
            line(
                k,
                format!("model-source-{key}"),
                source_name(g).to_owned(),
                Some(brands::mark(source(g), k)),
                None,
                false,
                Some(filter == Some(&key)),
                false,
            )
            .h(ROW)
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                change(s, Some(key.clone()));
                tx.scroll_to_instant("model-list", 0.0, 0.0);
            }),
        );
        rows += 1;
    }
    menu.raw(back, 288.0, ROW).raw(
        scrollbar(
            k,
            list.min_h(0.0).scroll(rune::ScrollSpec {
                stick_bottom: false,
            }),
        ),
        288.0,
        (rows as f32 * ROW).min((room - 48.0).max(ROW)),
    )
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

pub(super) fn mode(s: &State, k: &Kit, bot: &Value, choice: &Choice, blocked: bool) -> Menu {
    let mut menu = mode_header(k, choice);
    let id = bot["id"].as_str().unwrap_or_default();
    let mut options = [choice.item, choice.alternative.unwrap_or(choice.item)];
    options.sort_by_key(|row| row["id"].is_string());
    for item in options {
        let follow = item["id"].is_null();
        let selected = choice.item["id"] == item["id"];
        let key = if follow {
            "model-mode-follow"
        } else {
            "model-mode-pin"
        };
        let label = if follow {
            "跟随首选"
        } else {
            "固定模型"
        };
        let mut patch = models::pick(bot, choice.group, item).ok();
        if let Some(body) = &mut patch {
            body["effort"] = json!(
                bot["effort"]
                    .as_str()
                    .filter(|level| models::supports(item, level))
            );
            if super::tab_of(s, bot).is_some() {
                body.as_object_mut().unwrap().remove("speed");
            }
        }
        let off = blocked || selected || patch.is_none();
        let ask = bot["team"].is_object().then(|| tr(label));
        let id = id.to_owned();
        menu = menu.raw(
            line(k, key, tr(label), None, None, false, Some(selected), false)
                .h(ROW)
                .disabled(off)
                .on_press(move |s: &mut State| {
                    if !off && let Some(body) = &patch {
                        s.model_menu.mode = false;
                        select_model(s, &id, body, ask.as_deref());
                    }
                }),
            288.0,
            ROW,
        );
    }
    menu
}
