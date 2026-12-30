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
/// Everyone gets the context key; only developers get the code, terminal and PR ones.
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
                    Some(pct) => format!("{used_s}\u{2003}{max_s}\u{2003}{pct}%"),
                    None => format!("{used_s}\u{2003}{max_s}"),
                }
            }
            None if self.used_tokens == 0 => {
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

pub(crate) fn sync_dev_context(s: &mut State) -> bool {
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
    if s.replies.dev_context_read == Some(stamp) {
        return false;
    }
    s.replies.dev_context_read = Some(stamp);
    // Old figures stay in sight until the answer.
    s.panel_cache.entry(path.clone()).or_default();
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

/// The context ring's width.
const RING: f32 = 18.0;

/// How full the context is: a faint track, the used share over it from twelve o'clock.
pub(super) fn context_ring(share: f32, ink: rune::Color, k: &Kit) -> El {
    use std::f32::consts::{FRAC_PI_2, TAU};
    const LINE: f32 = 2.5;
    let c = RING / 2.0;
    let r = c - LINE / 2.0;
    // The track is a border, not a stroke: a see-through stroke shows every joint of its curve.
    let track = el()
        .absolute(0.0, 0.0)
        .size(RING, RING)
        .radius(crate::theme::radius::PILL)
        .border(LINE, k.c.text_base.alpha(0.12));
    let mut shape = rune::Shape::new();
    if share > 0.0 {
        let (from, to) = crate::view::parts::capped_arc(0.0, share.min(1.0) * TAU, LINE, r);
        let steps = (share.min(1.0) * 48.0).ceil().max(2.0) as usize;
        let arc: Vec<[f32; 2]> = (0..=steps)
            .map(|i| {
                let a = from + (to - from) * i as f32 / steps as f32 - FRAC_PI_2;
                [c + r * a.cos(), c + r * a.sin()]
            })
            .collect();
        shape = shape.stroke_with(arc, false, LINE, rune::LineCap::Round, ink);
    }
    row()
        .size(RING, RING)
        .a11y_hidden()
        .child(track)
        .child(rune::canvas(shape).absolute(0.0, 0.0).size(RING, RING))
}

/// The room a key leaves right of its words.
const WORD_PAD: f32 = 10.0;
const GLYPH: &str = "strip-glyph";

/// One key of the toolbar: a glyph `width` wide and, once [`say`] adds them, words on what it
/// opens. `open` raises it while that is in sight, with the face the tabs of a strip share.
pub(super) fn strip_key(
    k: &Kit,
    key: &'static str,
    label: String,
    size: f32,
    open: bool,
    (glyph, width): (El, f32),
) -> El {
    let anchor = key.to_owned();
    let face = capsule_chip(k, key, Some(label.clone()))
        .h(size)
        .px((size - width) / 2.0)
        .expanded(open)
        .cursor(rune::Cursor::Default)
        .hover_group()
        .origin(0.5, 1.0)
        .press_scale((size - 1.0) / size)
        .press_motion(super::motion::PRESS, super::motion::CONTROL_SPRING)
        // The open panel says it, and a tooltip would cover its title.
        .help(if open { String::new() } else { label.clone() })
        .child(row().key(GLYPH).center_y().a11y_hidden().child(glyph));
    let face = if open {
        face.hover(rune::Color::TRANSPARENT)
            .paint_order(-1)
            .child(super::motion::selection(
                super::tabs::chosen(k, el()),
                "chat-tools",
                crate::theme::radius::PILL,
            ))
    } else {
        face
    };
    super::icon_key::say_name(face, label).on_drawn_layout_tx(move |s: &mut State, rect, tx| {
        s.motion.record_anchor(&anchor, rect);
        tx.live_only();
    })
}

/// A [`strip_key`]'s glyph.
pub(super) fn strip_glyph(k: &Kit, glyph: &'static rune::Icon, open: bool) -> (El, f32) {
    let ink = if open { k.c.text_accent } else { k.c.icon_base };
    let over = super::icons::action_hover_ink(k, ink);
    (
        super::icons::hover_glyph(glyph, 15.0, 2.0, [ink, over], open),
        15.0,
    )
}

/// Words beside a [`strip_key`]'s glyph, no wider than `most`, before anything else it says.
pub(super) fn say(key: &mut El, name: &'static str, words: &str, most: f32, k: &Kit) {
    let words = text(words.to_owned())
        .key(name)
        .font(font(k, 12.0, 500.0))
        .color(k.c.text_base)
        .max_lines(1)
        .max_w(most)
        .truncate();
    let after = |child: &El| child.key_ref() == Some(GLYPH);
    let at = key.children.iter().position(after).map_or(0, |at| at + 1);
    key.children.insert(at, words);
    *key = std::mem::replace(key, el()).pr(WORD_PAD);
}

/// What [`say`] adds to a key's width: the words, the gap before them and the wider edge.
pub(super) fn said(words: f32) -> f32 {
    words + WORD_PAD
}

/// What a developer's Bot works on, for the Code key: a short name to write beside it, and all of
/// it for the tooltip.
pub(super) fn repository(ctx: &DevContext) -> Option<(String, String)> {
    let (repo, branch) = (ctx.repo.unwrap_or_default(), ctx.branch.unwrap_or_default());
    let short = repo.rsplit('/').next().unwrap_or(repo);
    let short = if short.is_empty() { branch } else { short };
    if short.is_empty() {
        return None;
    }
    let mut about: Vec<String> = [repo, branch]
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
    Some((short.to_owned(), about.join(", ")))
}

/// The Context key: a ring of the used share, which it also says in words once that runs high.
pub(super) fn context_key(s: &State, k: &Kit, meter: &DevContextMeter) -> El {
    let tone = meter.tone();
    let ink = match tone {
        ContextTone::Normal => k.c.icon_base,
        ContextTone::Warning => k.c.warning.fg,
        ContextTone::Danger => crate::theme::danger(k),
    };
    let share = meter.pct.map_or(0.0, |pct| pct as f32 / 100.0);
    let open = super::chat_side::shows(s, crate::model::ChatSideTab::Context);
    let used = genmubot_client_core::i18n::t("上下文已用 {0}", &[&meter.label()]);
    let key = strip_key(
        k,
        CONTEXT_MENU,
        used,
        28.0,
        open,
        (context_ring(share, ink, k), RING),
    );
    match meter.pct {
        Some(pct) if tone != ContextTone::Normal => key.pr(8.0).child(
            text(format!("{pct}%"))
                .font(crate::theme::tnum(font(k, 12.0, 600.0)))
                .color(ink)
                .max_lines(1)
                .a11y_hidden(),
        ),
        _ => key,
    }
}

/// What a developer's Bot has open outside this conversation: its PR, and the computer it runs on
/// while that is offline.
pub(super) fn dev_links(
    s: &State,
    k: &Kit,
    bot_id: &str,
    bot: Option<&Value>,
    ctx: &DevContext,
    settings_width: f32,
) -> Vec<El> {
    let mut pills: Vec<El> = Vec::new();
    let success_dot = crate::theme::status(k.dark, crate::theme::Kind::Success).fill;
    let dot = |color, size: f32| {
        el().size(size, size)
            .radius(crate::theme::radius::PILL)
            .fill(color)
            .a11y_hidden()
    };
    let name_font = font(k, 12.0, 500.0);

    // The PR: a dot while it is followed, then its number; it opens the PR card.
    if let Some((repo, number, following)) = ctx.pull {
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
    if let Some((node_name, false)) = ctx.node {
        let label = tr(node_name);
        let offline = tr("不在线");
        let offline_label = format!("{label}\u{2003}{offline}");
        let face = font(k, 12.0, 400.0);
        let name_room =
            (120.0 - 4.0 - rune::text::measure(&offline, &[], face, None).0.ceil()).max(0.0);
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
        .children((name_room > 0.0).then(|| {
            text(label)
                .font(face)
                .color(k.c.text_muted)
                .max_lines(1)
                .max_w(name_room)
                .truncate()
                .a11y_hidden()
        }))
        .child(
            text(offline)
                .font(face)
                .color(k.c.text_muted)
                .max_lines(1)
                .a11y_hidden(),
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
    pills
}
