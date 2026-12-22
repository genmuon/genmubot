use super::*;

pub(crate) fn dev_context_path(bot_id: &str, thread: Option<&str>) -> String {
    let encoded_bot = crate::composition::encode(bot_id);
    match thread.filter(|t| !t.is_empty()) {
        Some(t) => format!(
            "/bots/{encoded_bot}/dev-context?thread={}",
            crate::composition::encode(t)
        ),
        None => format!("/bots/{encoded_bot}/dev-context"),
    }
}

/// Whether the toolbar reads this conversation's context: a wide window and a plain Bot.
/// Everyone gets the context ring; only developers get the repository and PR chips.
pub(in crate::view) fn context_eligible(bot: Option<&Value>, narrow: bool) -> bool {
    !narrow && bot.is_some_and(|b| !b["members"].is_array() && b["special"].is_null())
}

pub(super) fn dev_context_value<'a>(s: &'a State, bot_id: &str) -> Option<&'a Value> {
    let path = dev_context_path(bot_id, s.thread.as_deref());
    s.panel_cache.get(&path).filter(|value| value.is_object())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::view) enum ContextTone {
    Normal,
    Warning,
    Danger,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::view) enum ContextCategoryKey {
    Messages,
    McpTools,
    SystemTools,
    SystemPrompt,
    Skills,
    Memory,
}

impl ContextCategoryKey {
    pub(super) fn parse(raw: &str) -> Option<Self> {
        match raw {
            "messages" => Some(Self::Messages),
            "mcp_tools" => Some(Self::McpTools),
            "system_tools" => Some(Self::SystemTools),
            "system_prompt" => Some(Self::SystemPrompt),
            "skills" => Some(Self::Skills),
            "memory" => Some(Self::Memory),
            _ => None,
        }
    }

    pub(in crate::view) const fn id(self) -> &'static str {
        match self {
            Self::Messages => "messages",
            Self::McpTools => "mcp-tools",
            Self::SystemTools => "system-tools",
            Self::SystemPrompt => "system-prompt",
            Self::Skills => "skills",
            Self::Memory => "memory",
        }
    }

    pub(in crate::view) const fn label_key(self) -> &'static str {
        match self {
            Self::Messages => "对话消息",
            Self::McpTools => "MCP 工具",
            Self::SystemTools => "系统工具",
            Self::SystemPrompt => "系统提示词",
            Self::Skills => "技能",
            Self::Memory => "记忆文件",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::view) struct ContextBreakdownItem {
    pub(in crate::view) name: String,
    pub(in crate::view) tokens: u64,
    pub(in crate::view) shared: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::view) struct ContextBreakdownCategory {
    pub(in crate::view) key: ContextCategoryKey,
    pub(in crate::view) tokens: u64,
    pub(in crate::view) items: Vec<ContextBreakdownItem>,
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::view) struct DevContextMeter {
    pub(in crate::view) used_tokens: u64,
    pub(in crate::view) max_tokens: Option<u64>,
    pub(in crate::view) pct: Option<u64>,
    pub(in crate::view) turns: u64,
    pub(super) continuation: bool,
    pub(in crate::view) model: Option<String>,
    pub(in crate::view) last_compacted_at: Option<String>,
    pub(in crate::view) free_tokens: Option<u64>,
    pub(in crate::view) breakdown: Vec<ContextBreakdownCategory>,
    /// Every token the conversation's runs reported, what those paid by the call cost, and the
    /// paid tokens no price is known for.
    pub(in crate::view) spend_tokens: u64,
    pub(in crate::view) api_usd: f64,
    pub(in crate::view) api_unpriced: u64,
}

impl DevContextMeter {
    pub(super) fn parse(value: &Value) -> Option<Self> {
        Self::read(value, false)
    }

    fn read(value: &Value, details: bool) -> Option<Self> {
        if !value.is_object() {
            return None;
        }
        let used_tokens = value["used_tokens"].as_u64().unwrap_or(0);
        let turns = value["turns"].as_u64().unwrap_or(0);
        if used_tokens == 0 && turns == 0 {
            return None;
        }
        let max_tokens = value["max_tokens"].as_u64().filter(|&m| m > 0);
        let pct = value["pct"]
            .as_u64()
            .or_else(|| max_tokens.map(|max| ((used_tokens.saturating_mul(100)) / max).min(100)));
        let free_tokens = value["free_tokens"]
            .as_u64()
            .or_else(|| max_tokens.map(|max| max.saturating_sub(used_tokens)));
        let breakdown = value["breakdown"]
            .as_array()
            .filter(|_| details)
            .map(|arr| {
                arr.iter()
                    .filter_map(|entry| {
                        let key = ContextCategoryKey::parse(entry["key"].as_str()?)?;
                        let tokens = entry["tokens"].as_u64().unwrap_or(0);
                        let items = entry["items"]
                            .as_array()
                            .map(|items| {
                                items
                                    .iter()
                                    .filter_map(|item| {
                                        let name = item["name"]
                                            .as_str()
                                            .map(str::trim)
                                            .filter(|s| !s.is_empty())?
                                            .to_owned();
                                        let tokens = item["tokens"].as_u64().unwrap_or(0);
                                        let shared = item["shared"] == true;
                                        Some(ContextBreakdownItem {
                                            name,
                                            tokens,
                                            shared,
                                        })
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        Some(ContextBreakdownCategory { key, tokens, items })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(Self {
            used_tokens,
            max_tokens,
            pct,
            turns,
            continuation: value["continuation"] == true,
            model: value["model"]
                .as_str()
                .filter(|m| !m.trim().is_empty())
                .map(str::to_owned),
            last_compacted_at: value["last_compacted_at"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned),
            free_tokens,
            breakdown,
            spend_tokens: value["spend"]["tokens"].as_u64().unwrap_or(0),
            api_usd: value["spend"]["api_usd"]
                .as_f64()
                .filter(|usd| usd.is_finite() && *usd > 0.0)
                .unwrap_or(0.0),
            api_unpriced: value["spend"]["api_unpriced"].as_u64().unwrap_or(0),
        })
    }

    pub(in crate::view) fn tone(&self) -> ContextTone {
        match self.pct {
            Some(pct) if pct >= 90 => ContextTone::Danger,
            Some(pct) if pct >= 75 => ContextTone::Warning,
            _ => ContextTone::Normal,
        }
    }

    pub(in crate::view) fn label(&self) -> String {
        match self.max_tokens {
            Some(max) => {
                let used_s = format_context_tokens(self.used_tokens);
                let max_s = format_context_tokens(max);
                match self.pct {
                    Some(pct) => format!("{used_s} / {max_s} · {pct}%"),
                    None => format!("{used_s} / {max_s}"),
                }
            }
            None if self.turns > 0 => {
                genmubot_client_core::i18n::t("{0} 轮", &[&self.turns.to_string()])
            }
            None => format_context_tokens(self.used_tokens),
        }
    }
}

pub(in crate::view) fn format_context_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        let s = format!("{:.1}", n as f64 / 1_000_000.0);
        format!("{}M", s.strip_suffix(".0").unwrap_or(&s))
    } else if n >= 10_000 {
        format!("{}k", n / 1_000)
    } else if n >= 1_000 {
        let s = format!("{:.1}", n as f64 / 1_000.0);
        format!("{}k", s.strip_suffix(".0").unwrap_or(&s))
    } else {
        n.to_string()
    }
}

pub(super) struct DevContext<'a> {
    pub(super) repo: Option<&'a str>,
    pub(super) branch: Option<&'a str>,
    pub(super) worktree: bool,
    pub(super) pull: Option<(&'a str, u64, bool)>,
    pub(super) node: Option<(&'a str, bool)>,
    pub(super) context: Option<DevContextMeter>,
}

impl<'a> DevContext<'a> {
    pub(super) fn parse(ctx: &'a Value) -> Option<Self> {
        let non_empty = |v: &'a Value| v.as_str().filter(|s| !s.is_empty());
        let parsed = Self {
            repo: non_empty(&ctx["repo"]),
            branch: non_empty(&ctx["branch"]),
            worktree: ctx["worktree"] == true,
            pull: ctx["pull"]
                .is_object()
                .then(|| {
                    Some((
                        non_empty(&ctx["pull"]["repo"])?,
                        ctx["pull"]["number"].as_u64().filter(|n| *n > 0)?,
                        ctx["pull"]["following"] == true,
                    ))
                })
                .flatten(),
            node: ctx["node"]
                .is_object()
                .then(|| {
                    Some((
                        non_empty(&ctx["node"]["name"])?,
                        ctx["node"]["online"] == true,
                    ))
                })
                .flatten(),
            context: DevContextMeter::parse(&ctx["context"]),
        };
        (parsed.repo.is_some()
            || parsed.branch.is_some()
            || parsed.pull.is_some()
            || parsed.node.is_some()
            || parsed.context.is_some())
        .then_some(parsed)
    }
}

pub(in crate::view) fn context_meter(s: &State, bot: Option<&Value>) -> Option<DevContextMeter> {
    if !context_eligible(bot, false) {
        return None;
    }
    let ctx = dev_context_value(s, s.selected.as_deref()?)?;
    DevContextMeter::read(
        &ctx["context"],
        s.chat_side_tab == crate::model::ChatSideTab::Context,
    )
}

pub(super) fn dev_context<'a>(
    s: &'a State,
    bot_id: &str,
    bot: Option<&Value>,
    narrow: bool,
) -> Option<DevContext<'a>> {
    if !context_eligible(bot, narrow) {
        return None;
    }
    dev_context_value(s, bot_id).and_then(DevContext::parse)
}

#[cfg(test)]
pub(super) fn dev_capsule_visible(s: &State, bot: Option<&Value>, narrow: bool) -> bool {
    s.developer
        && bot
            .and_then(|b| b["id"].as_str())
            .and_then(|id| dev_context(s, id, bot, narrow))
            .is_some()
}

pub(in crate::view) fn sync_dev_context(s: &mut State) -> bool {
    if !s.ready || s.fixture {
        return false;
    }
    let Some(bot_id) = s.selected.as_deref() else {
        return false;
    };
    let Some(bot) = s.bots.iter().find(|b| b["id"].as_str() == Some(bot_id)) else {
        return false;
    };
    if !context_eligible(Some(bot), false) {
        return false;
    }
    let path = dev_context_path(bot_id, s.thread.as_deref());
    let stamp = (s.chat_view, s.backend_session);
    if s.panel_cache.contains_key(&path) || s.replies.dev_context_read == Some(stamp) {
        return false;
    }
    s.replies.dev_context_read = Some(stamp);
    s.panel_cache.insert(path.clone(), Value::Null);
    s.dispatch(Action::ReadPanel(path));
    true
}

/// One chip of the toolbar: 28 points tall in its 32-point row, a button when it has a
/// label.
pub(super) fn capsule_chip(k: &Kit, key: &'static str, label: Option<String>) -> El {
    let chip = row()
        .key(key)
        .h(28.0)
        .px(8.0)
        .gap(5.0)
        .center_y()
        .radius(crate::theme::radius::PILL);
    match label {
        Some(label) => chip
            .role("button")
            .label(label)
            .focusable(true)
            .focus_halo(k, crate::theme::radius::PILL)
            .hover(crate::theme::hover_fill(k))
            .press(k.c.pressed),
        None => chip,
    }
}

/// The context ring's 18 points: a faint track, the used share from twelve o'clock.
pub(super) fn context_ring(share: f32, ink: rune::Color, k: &Kit) -> El {
    use std::f32::consts::{FRAC_PI_2, TAU};
    const SIZE: f32 = 18.0;
    let (c, line) = (SIZE / 2.0, 2.5);
    let r = c - line / 2.0;
    // The track is a border, not a stroke: a see-through stroke shows every joint of its curve.
    let track = el()
        .absolute(0.0, 0.0)
        .size(SIZE, SIZE)
        .radius(crate::theme::radius::PILL)
        .border(line, k.c.text_base.alpha(0.12));
    let mut shape = rune::Shape::new();
    if share > 0.0 {
        let (from, to) = (-FRAC_PI_2, -FRAC_PI_2 + share.min(1.0) * TAU);
        let steps = (((to - from) / TAU) * 48.0).ceil().max(2.0) as usize;
        let arc: Vec<[f32; 2]> = (0..=steps)
            .map(|i| {
                let a = from + (to - from) * i as f32 / steps as f32;
                [c + r * a.cos(), c + r * a.sin()]
            })
            .collect();
        shape = shape.stroke_with(arc, false, line, rune::LineCap::Round, ink);
    }
    row()
        .size(SIZE, SIZE)
        .a11y_hidden()
        .child(track)
        .child(rune::canvas(shape).absolute(0.0, 0.0).size(SIZE, SIZE))
}

/// The toolbar's chips, few and icon-led. A developer's, while `chips` has room for them:
/// the repository (its branch, worktree and where it runs in its hover help), the PR and the run
/// location only while it is offline. Everyone's: the context ring, once there is usage to show,
/// which offers Compact context.
pub(super) fn dev_context_pills(
    s: &State,
    k: &Kit,
    bot_id: &str,
    bot: Option<&Value>,
    narrow: bool,
    settings_width: f32,
    chips: bool,
) -> Vec<El> {
    let mut pills: Vec<El> = Vec::new();
    let Some(ctx) = dev_context(s, bot_id, bot, narrow) else {
        return pills;
    };
    let chips = chips && s.developer;
    let success_dot = crate::theme::status(k.dark, crate::theme::Kind::Success).fill;
    let dot = |color, size: f32| {
        el().size(size, size)
            .radius(crate::theme::radius::PILL)
            .fill(color)
            .a11y_hidden()
    };
    let name_font = font(k, 12.0, 500.0);
    // Like the side panel's tabs, the repository and the ring leave the message box the keyboard.
    let typing = typing(s, super::quota::PHONE);

    // The repository: its glyph and short name; the branch, worktree and node on hover.
    if chips && (ctx.repo.is_some() || ctx.branch.is_some()) {
        let full_repo = ctx.repo.unwrap_or_default();
        let short = full_repo.rsplit('/').next().unwrap_or(full_repo);
        let shown = if short.is_empty() {
            ctx.branch.unwrap_or_default()
        } else {
            short
        };
        let glyph = if full_repo.contains('/') {
            &icons::GITHUB
        } else {
            &super::panels::icons::FOLDER
        };
        let mut about: Vec<String> = [full_repo, ctx.branch.unwrap_or_default()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .map(str::to_owned)
            .collect();
        if ctx.worktree {
            about.push(tr("工作树"));
        }
        if let Some((node, true)) = ctx.node {
            about.push(tr(node));
        }
        let about = about.join(" · ");
        let chip = capsule_chip(k, "dev-capsule-repo", Some(about.clone()))
            .help(format!("{about}\n{}", tr("查看代码变更")))
            .preserve_focus_on_press(typing)
            .child(rune::icon(glyph, 14.0).color(k.c.text_weak).a11y_hidden())
            .child(
                text(shown)
                    .font(name_font)
                    .color(k.c.text_base)
                    .max_lines(1)
                    .max_w(120.0)
                    .truncate(),
            );
        pills.push(chip.on_press(|s: &mut State| {
            super::chat_side::open_tab(s, crate::model::ChatSideTab::Changes);
        }));
    }

    // The PR: a dot while it is followed, then its number; it opens the PR card.
    if let (true, Some((repo, number, following))) = (chips, ctx.pull) {
        let url = format!("https://github.com/{repo}/pull/{number}");
        let pull_bot = bot_id.to_owned();
        let ink = if following {
            success_dot
        } else {
            k.c.text_muted.alpha(0.6)
        };
        pills.push(
            capsule_chip(k, "dev-capsule-pull", Some(format!("PR #{number}")))
                .gap(4.0)
                .help(format!("{repo} #{number}"))
                .child(dot(ink, 6.0))
                .child(
                    text(format!("#{number}"))
                        .font(crate::theme::tnum(name_font))
                        .color(k.c.text_accent)
                        .max_lines(1),
                )
                .on_press(move |s: &mut State| {
                    let kind = if s.is_team_bot(&pull_bot) {
                        "team-github"
                    } else {
                        "github"
                    };
                    super::connector_widget::pull::open_link_with(s, &url, kind);
                }),
        );
    }

    // Where it runs earns a chip only while that computer is offline.
    if let (true, Some((node_name, false))) = (chips, ctx.node) {
        let label = tr(node_name);
        let offline_label = genmubot_client_core::i18n::t("{0} · 不在线", &[&label]);
        let readiness = bot.and_then(crate::model::development_readiness_for);
        let clickable = !s.chat_only() || readiness.is_some();
        let mut chip = capsule_chip(
            k,
            "dev-capsule-node",
            clickable.then(|| offline_label.clone()),
        )
        .gap(4.0)
        .help(offline_label.clone())
        .child(dot(k.c.text_muted.alpha(0.6), 6.0))
        .child(
            text(offline_label.clone())
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .max_lines(1)
                .max_w(120.0)
                .truncate(),
        );
        if !clickable {
            chip = chip.label(offline_label);
        }
        if clickable {
            let id = bot_id.to_owned();
            chip = chip.on_press(move |s: &mut State| {
                if !s.chat_only() {
                    super::bot_details::open(s, &id, settings_width);
                    if s.bot_details.bot.as_deref() == Some(id.as_str())
                        && super::bot_details::showing(s)
                    {
                        super::bot_details::select_tab(s, super::bot_details::Tab::Access);
                    }
                } else if let Some(path) = readiness.as_deref() {
                    open_panel(s, READINESS_PANEL, None);
                    super::bot_details::request_development_readiness(s, path);
                }
            });
        }
        pills.push(chip);
    }

    // The context ring: quiet while there is room, its share in words once it runs high.
    if let Some(meter) = ctx.context {
        let tone = meter.tone();
        let ink = match tone {
            ContextTone::Normal => k.c.text_accent,
            ContextTone::Warning => k.c.warning.fg,
            ContextTone::Danger => crate::theme::danger(k),
        };
        let used = genmubot_client_core::i18n::t("上下文已用 {0}", &[&meter.label()]);
        let share = meter.pct.map_or(0.0, |pct| pct as f32 / 100.0);
        let side = !narrow
            && bot.is_some_and(|b| !b["members"].is_array())
            && (!s.chat_only() || (s.developer && bot.is_some_and(|b| b["team"].is_object())));
        let expanded = if side {
            s.chat_side && s.chat_side_tab == crate::model::ChatSideTab::Context
        } else {
            s.panel.as_deref() == Some(CONTEXT_MENU)
        };
        s.motion.mark_mounted_anchor(CONTEXT_MENU);
        let mut chip = capsule_chip(k, CONTEXT_MENU, Some(used.clone()))
            .help(format!(
                "{used}\n{}",
                tr(if side {
                    "查看上下文详情"
                } else {
                    "压缩上下文"
                })
            ))
            .expanded(expanded)
            .on_press(move |s: &mut State| {
                if side {
                    if s.chat_side && s.chat_side_tab == crate::model::ChatSideTab::Context {
                        super::chat_side::close(s);
                    } else {
                        super::chat_side::open_tab(s, crate::model::ChatSideTab::Context);
                    }
                } else {
                    open_panel(s, CONTEXT_MENU, None);
                }
            })
            .on_drawn_layout_tx(|s: &mut State, rect, tx| {
                s.motion.record_anchor(CONTEXT_MENU, rect);
                tx.live_only();
            })
            .px(5.0)
            .gap(4.0)
            .preserve_focus_on_press(typing)
            .child(context_ring(share, ink, k));
        if let (Some(pct), false) = (meter.pct, tone == ContextTone::Normal) {
            chip = chip.child(
                text(format!("{pct}%"))
                    .font(crate::theme::tnum(font(k, 12.0, 600.0)))
                    .color(ink)
                    .max_lines(1)
                    .a11y_hidden(),
            );
        }
        pills.push(chip);
    }
    pills
}

pub(in crate::view) fn context_menu(s: &State, k: &Kit) -> Option<menu::Menu> {
    let id = s.selected.as_deref()?;
    let bot = s.bots.iter().find(|b| b["id"] == id);
    let meter = dev_context(s, id, bot, false)?.context?;
    let summarizing = s.compact_running();
    let can_compact = s.can_compact_thread(id) && meter.turns > 0;
    let busy = !can_compact
        || summarizing
        || s.handoff_in_flight.is_some()
        || s.busy
        || s.running
        || !s.ready;
    let label = if summarizing {
        tr("正在压缩…")
    } else {
        tr("压缩上下文")
    };
    let used_summary = genmubot_client_core::i18n::t("上下文已用 {0}", &[&meter.label()]);
    let mut meta_parts = Vec::new();
    if meter.max_tokens.is_some() {
        meta_parts.push(genmubot_client_core::i18n::t(
            "{0} 轮",
            &[&meter.turns.to_string()],
        ));
    }
    if let Some(model) = meter.model.as_deref().filter(|m| !m.is_empty()) {
        meta_parts.push(model.to_owned());
    }
    let mut summary_col = col()
        .key("dev-capsule-context-summary")
        .w_full()
        .px(10.0)
        .py(6.0)
        .gap(2.0)
        .child(
            text(used_summary)
                .font(crate::theme::tnum(font(k, 12.0, 500.0)))
                .color(k.c.text_base)
                .max_lines(1)
                .truncate(),
        );
    let summary_h = if !meta_parts.is_empty() {
        summary_col = summary_col.child(
            text(meta_parts.join(" · "))
                .font(crate::theme::tnum(font(k, 12.0, 400.0)))
                .color(k.c.text_muted)
                .max_lines(1)
                .truncate(),
        );
        44.0
    } else {
        28.0
    };
    let disabled_reason = if !summarizing && busy {
        if s.running || s.busy {
            Some(tr("回复完成后可压缩"))
        } else if meter.turns == 0 {
            Some(tr("新对话暂无可压缩内容"))
        } else if !can_compact {
            Some(tr("当前对话暂不支持压缩"))
        } else if !s.ready {
            Some(tr("后台尚未连接"))
        } else {
            None
        }
    } else {
        None
    };
    let mut list = menu::Menu::new(268.0)
        .raw(summary_col, 260.0, summary_h)
        .sep()
        .item("dev-capsule-handoff", label, |s: &mut State| {
            super::panels::close(s);
            s.queue_handoff_thread();
        })
        .icon(&icons::SPARKLES)
        .disabled(busy);
    if let Some(reason) = disabled_reason {
        list = list.detail(reason);
    }
    Some(list)
}
