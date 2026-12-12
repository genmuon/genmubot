//! Interactive Dynamic Island cards for pending `ask_user` questions (option selection) and
//! pending approvals, allowing one-click choices without pulling Genmubot in front of other apps.
use super::super::notifications::Target;
use crate::model::{Action, State};
use crate::theme::{FocusHalo, font, tr};
use crate::view::icons;
use genmubot_client_core::i18n::t;
use rune::{El, col, row, text};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Maximum inline option chips shown directly on the Dynamic Island before offering a jump chip.
const MAX_INLINE_OPTIONS: usize = 8;
/// Matches `view/timeline.rs::submit_answers`.
const MAX_ANSWER_BYTES: usize = 32_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct QuestionStep {
    pub prompt: String,
    pub options: Vec<String>,
    pub multiple: bool,
    pub secret: bool,
    pub command: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CardKind {
    Question {
        steps: Vec<QuestionStep>,
    },
    Approval {
        summary: String,
        detail: Option<String>,
        quick_approve: bool,
        can_decide: bool,
        expired: bool,
        reject_label: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ActionItem {
    pub id: String,
    pub payload_hash: String,
    /// `bot_id` routed to `Action::Approve` / `Action::Answer`.
    pub bot_id: String,
    /// Bot to navigate to when jumping to the main window (group/room or owning bot).
    pub home_bot: String,
    pub bot_name: String,
    pub thread: Option<String>,
    pub kind: CardKind,
}

impl ActionItem {
    pub(super) fn target(&self) -> Target {
        Target {
            bot: self.home_bot.clone(),
            tab: self.thread.clone(),
        }
    }

    pub(super) fn is_question(&self) -> bool {
        matches!(self.kind, CardKind::Question { .. })
    }
}

/// Local transient drafting state inside the Dynamic Island overlay for multi-select and
/// multi-step questions, automatically reset whenever the active action or its hash changes.
#[derive(Clone, Debug, Default)]
pub(super) struct CardDraft {
    pub action_id: String,
    pub payload_hash: String,
    pub step: usize,
    pub chosen: HashMap<usize, Vec<String>>,
}

impl CardDraft {
    pub(super) fn sync(&mut self, item: &ActionItem) {
        if self.action_id != item.id || self.payload_hash != item.payload_hash {
            self.action_id = item.id.clone();
            self.payload_hash = item.payload_hash.clone();
            self.step = 0;
            self.chosen.clear();
        }
        if let CardKind::Question { steps } = &item.kind {
            if steps.is_empty() {
                self.step = 0;
            } else if self.step >= steps.len() {
                self.step = steps.len() - 1;
            }
        }
    }

    pub(super) fn clear(&mut self) {
        self.action_id.clear();
        self.payload_hash.clear();
        self.step = 0;
        self.chosen.clear();
    }

    pub(super) fn selected_count(&self, step: usize) -> usize {
        self.chosen.get(&step).map_or(0, Vec::len)
    }

    pub(super) fn has_any_answer(&self) -> bool {
        self.chosen.values().any(|v| !v.is_empty())
    }
}

fn bot_name(s: &State, bot_id: &str) -> String {
    s.bots
        .iter()
        .find(|b| b["id"] == bot_id)
        .and_then(|b| b["name"].as_str())
        .filter(|n| !n.is_empty())
        .unwrap_or("Bot")
        .to_owned()
}

fn parse_question_steps(action: &Value) -> Vec<QuestionStep> {
    action["request"]["body"]["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|q| {
            let prompt = q["question"].as_str().unwrap_or("").trim().to_owned();
            let options = q["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|o| o.trim().to_owned())
                .filter(|o| !o.is_empty())
                .collect();
            let command = q["command"]
                .as_str()
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .map(str::to_owned);
            QuestionStep {
                prompt,
                options,
                multiple: q["multiple"] == true,
                secret: q["secret"] == true,
                command,
            }
        })
        .collect()
}

fn approval_detail(action: &Value) -> Option<String> {
    let connector = action["connector"].as_str().unwrap_or("");
    let request = &action["request"];
    let path = request["path"].as_str().unwrap_or("");
    let body = &request["body"];

    if connector == "permission" {
        for key in [
            "command",
            "file_path",
            "path",
            "url",
            "pattern",
            "description",
        ] {
            if let Some(val) = body["input"][key]
                .as_str()
                .map(str::trim)
                .filter(|v| !v.is_empty())
            {
                return Some(truncate_chars(val, 96));
            }
        }
    }
    if connector == "mail"
        && let Some(to) = body["to"].as_str().filter(|v| !v.is_empty())
    {
        let subject = body["subject"].as_str().unwrap_or("").trim();
        if subject.is_empty() {
            return Some(t("发给 {0}", &[to]));
        }
        return Some(format!(
            "{} · {}",
            t("发给 {0}", &[to]),
            truncate_chars(subject, 56)
        ));
    }
    if connector == "computer"
        && let Some(computer) = body["computer"].as_str().filter(|v| !v.is_empty())
    {
        return Some(computer.to_owned());
    }
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    if let ["repos", owner, repo, rest @ ..] = parts.as_slice() {
        let mut out = format!("{owner}/{repo}");
        match rest {
            ["pulls", number, ..] => out.push_str(&format!(" · PR #{number}")),
            ["issues", number, ..] => out.push_str(&format!(" · Issue #{number}")),
            ["git", "refs", "heads", branch @ ..] if !branch.is_empty() => {
                out.push_str(&format!(" · {}", branch.join("/")));
            }
            _ => {}
        }
        return Some(out);
    }
    for key in ["title", "summary", "name", "to", "channel", "branch"] {
        if let Some(val) = body[key].as_str().map(str::trim).filter(|v| !v.is_empty()) {
            return Some(truncate_chars(val, 80));
        }
    }
    None
}

fn truncate_chars(input: &str, max: usize) -> String {
    let single_line: String = input
        .chars()
        .map(|c| {
            if matches!(c, '\r' | '\n' | '\t') {
                ' '
            } else {
                c
            }
        })
        .filter(|c| !c.is_control())
        .collect();
    let trimmed = single_line.trim();
    if trimmed.chars().count() <= max {
        trimmed.to_owned()
    } else {
        let mut out: String = trimmed.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn build_question_item(
    s: &State,
    action: &Value,
    fallback_bot: &str,
    fallback_thread: Option<String>,
) -> Option<ActionItem> {
    if action["status"].as_str().is_some_and(|st| st != "pending")
        || action["approval_notice"].is_string()
    {
        return None;
    }
    let id = action["id"].as_str().filter(|v| !v.is_empty())?.to_owned();
    let payload_hash = action["payload_hash"]
        .as_str()
        .filter(|v| !v.is_empty())?
        .to_owned();
    let steps = parse_question_steps(action);
    if steps.is_empty() {
        return None;
    }
    let bot_id = action["bot_id"]
        .as_str()
        .filter(|v| !v.is_empty())
        .unwrap_or(fallback_bot)
        .to_owned();
    let home_bot = action["home"]
        .as_str()
        .filter(|v| !v.is_empty())
        .unwrap_or(&bot_id)
        .to_owned();
    let thread = action["thread"]
        .as_str()
        .map(|t| {
            if t.is_empty() {
                String::new()
            } else {
                t.to_owned()
            }
        })
        .or(fallback_thread);
    Some(ActionItem {
        id,
        payload_hash,
        bot_name: bot_name(s, &home_bot),
        bot_id,
        home_bot,
        thread,
        kind: CardKind::Question { steps },
    })
}

fn build_approval_item(
    s: &State,
    action: &Value,
    fallback_bot: &str,
    fallback_thread: Option<String>,
) -> Option<ActionItem> {
    if action["status"].as_str().is_some_and(|st| st != "pending")
        || action["connector"] == "question"
        || action["approval_notice"].is_string()
        || !action["request"].is_object()
    {
        return None;
    }
    let id = action["id"].as_str().filter(|v| !v.is_empty())?.to_owned();
    let payload_hash = action["payload_hash"]
        .as_str()
        .filter(|v| !v.is_empty())?
        .to_owned();
    let bot_id = action["bot_id"]
        .as_str()
        .filter(|v| !v.is_empty())
        .unwrap_or(fallback_bot)
        .to_owned();
    let home_bot = action["home"]
        .as_str()
        .filter(|v| !v.is_empty())
        .unwrap_or(&bot_id)
        .to_owned();
    let thread = action["thread"]
        .as_str()
        .map(|t| {
            if t.is_empty() {
                String::new()
            } else {
                t.to_owned()
            }
        })
        .or(fallback_thread);
    let can_decide = action["can_decide"] != false;
    let expired = crate::view::timeline::approvals::is_expired(action);
    let quick_approve = can_decide
        && !expired
        && crate::view::sidebar::batch_approve_eligible(action)
        && crate::view::timeline::approvals::approve_ready(action);
    let summary = crate::view::sidebar::tray_action_summary(s, action);
    let detail = approval_detail(action);
    let reject_label = if action["connector"] == "report" {
        tr("不发送")
    } else {
        tr("拒绝")
    };
    Some(ActionItem {
        id,
        payload_hash,
        bot_name: bot_name(s, &home_bot),
        bot_id,
        home_bot,
        thread,
        kind: CardKind::Approval {
            summary,
            detail,
            quick_approve,
            can_decide,
            expired,
            reject_label,
        },
    })
}

/// Collects all actionable pending questions and approvals across the active chat and global
/// waiting queues. Currently selected Bot's items come first, with questions prioritized before
/// approvals so user choices are immediately surfaced.
pub(super) fn collect(s: &State) -> Vec<ActionItem> {
    if !s.ready {
        return Vec::new();
    }
    let mut items = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let selected = s.selected.as_deref().unwrap_or("");
    let current_thread = Some(s.thread.clone().unwrap_or_default());

    // 1. Active conversation's pending questions first (works for personal, team, fixtures, old servers).
    for m in &s.messages {
        if m["role"] == "question"
            && let Some(item) =
                build_question_item(s, &m["action"], selected, current_thread.clone())
            && seen.insert(item.id.clone())
        {
            items.push(item);
        }
    }

    // 2. Global pending questions across personal Bots.
    for action in &s.waiting_questions {
        if let Some(item) = build_question_item(s, action, "", None)
            && !is_hidden_bot(s, &item.home_bot)
            && seen.insert(item.id.clone())
        {
            items.push(item);
        }
    }

    // 3. Active conversation's pending approvals (handles fixtures / local state immediately).
    for m in &s.messages {
        if m["role"] == "approval"
            && let Some(item) =
                build_approval_item(s, &m["action"], selected, current_thread.clone())
            && seen.insert(item.id.clone())
        {
            items.push(item);
        }
    }

    // 4. Global pending approvals across all personal & team Bots.
    for action in &s.waiting {
        if let Some(item) = build_approval_item(s, action, "", None)
            && !is_hidden_bot(s, &item.home_bot)
            && seen.insert(item.id.clone())
        {
            items.push(item);
        }
    }

    // Keep selected Bot's items first, then questions before approvals, preserving stable order.
    items.sort_by_key(|item| {
        let other_bot = usize::from(item.home_bot != selected);
        let is_approval = usize::from(!item.is_question());
        (other_bot, is_approval)
    });
    items
}

fn is_hidden_bot(s: &State, bot_id: &str) -> bool {
    !bot_id.is_empty()
        && s.bots
            .iter()
            .any(|b| b["id"] == bot_id && (b["hidden"] == true || b["deleted"] == true))
}

/// Formats multi-step or multi-select answers identically to `view/timeline.rs::submit_answers`.
pub(super) fn format_answers(
    steps: &[QuestionStep],
    chosen: &HashMap<usize, Vec<String>>,
) -> Option<String> {
    let sep = tr("、");
    let parts: Vec<String> = (0..steps.len())
        .map(|i| chosen.get(&i).map(|v| v.join(&sep)).unwrap_or_default())
        .collect();
    if !parts.iter().any(|p| !p.is_empty()) {
        return None;
    }
    let answer = if steps.len() == 1 {
        parts[0].clone()
    } else {
        let unanswered = tr("（没答）");
        let mut joined = steps
            .iter()
            .zip(&parts)
            .map(|(step, part)| {
                format!(
                    "{}：{}",
                    step.prompt,
                    if part.is_empty() { &unanswered } else { part }
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        if joined.len() > MAX_ANSWER_BYTES {
            let numbered = |omit_unanswered: bool| {
                parts
                    .iter()
                    .enumerate()
                    .filter(|(_, part)| !(omit_unanswered && part.is_empty()))
                    .map(|(i, part)| {
                        format!(
                            "{}. {}",
                            i + 1,
                            if part.is_empty() { &unanswered } else { part }
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            joined = numbered(false);
            if joined.len() > MAX_ANSWER_BYTES && parts.iter().any(String::is_empty) {
                joined = numbered(true);
            }
            if joined.len() > MAX_ANSWER_BYTES {
                return None;
            }
        }
        joined
    };
    if crate::composition::protected_chat_text(&answer) {
        return None;
    }
    Some(answer)
}

/// Conservative height estimate so the overlay OS window grows to fit the interactive card
/// cleanly on the first frame (before Rune reports `cx.layout_size("screen-island-card")`).
pub(super) fn estimate_height(item: &ActionItem, step_index: usize) -> f32 {
    match &item.kind {
        CardKind::Question { steps } => {
            let Some(step) = steps.get(step_index).or_else(|| steps.first()) else {
                return 120.0;
            };
            let prompt_lines = (step.prompt.chars().count() as f32 / 24.0)
                .ceil()
                .clamp(1.0, 4.0);
            let links_height = if crate::view::rich_links::extract_urls(&step.prompt).is_empty() {
                0.0
            } else {
                28.0
            };
            let options_height = if step.secret || step.command.is_some() || step.options.is_empty()
            {
                32.0
            } else {
                let shown = step.options.len().min(MAX_INLINE_OPTIONS);
                let total_chars: usize = step
                    .options
                    .iter()
                    .take(shown)
                    .map(|o| o.chars().count().min(20) + 4)
                    .sum();
                let rows = (total_chars as f32 / 22.0).ceil().clamp(1.0, 5.0);
                rows * 34.0 + 8.0
            };
            // padding (20) + header (24) + prompt + link copy row + options + footer (32) + gaps (28)
            (108.0 + prompt_lines * 19.0 + links_height + options_height).clamp(132.0, 348.0)
        }
        CardKind::Approval { detail, .. } => {
            let detail_h = if detail.is_some() { 22.0 } else { 0.0 };
            126.0 + detail_h
        }
    }
}

/// Builds the interactive Dynamic Island drawer card for `item`.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_card(
    view: &State,
    k: &rune_kit::Kit,
    shown_bot_id: &str,
    item: &ActionItem,
    index: usize,
    total: usize,
    draft: &CardDraft,
    width: f32,
) -> El {
    let warning = crate::theme::status(k.dark, crate::theme::Kind::Warning);
    let danger = crate::theme::status(k.dark, crate::theme::Kind::Danger);
    let same_bot = item.home_bot == shown_bot_id;

    let (dot_color, tag_text) = match &item.kind {
        CardKind::Question { steps } => {
            let is_secret = steps.first().is_some_and(|st| st.secret);
            let is_terminal = steps.first().is_some_and(|st| st.command.is_some());
            (
                warning.fill,
                if is_secret {
                    tr("安全输入")
                } else if is_terminal {
                    tr("需在终端执行")
                } else {
                    tr("等你选择")
                },
            )
        }
        CardKind::Approval {
            quick_approve,
            expired,
            can_decide,
            ..
        } => {
            if *expired {
                (danger.fill, tr("已过期"))
            } else if !*can_decide {
                (warning.fill, tr("需管理员审批"))
            } else if !*quick_approve {
                (danger.fill, tr("高风险 · 需查看详情"))
            } else {
                (warning.fill, tr("需要批准"))
            }
        }
    };

    let heading_label = if same_bot {
        tag_text
    } else {
        format!("{} · {tag_text}", item.bot_name)
    };

    let step_badge = match &item.kind {
        CardKind::Question { steps } if steps.len() > 1 => Some(
            row()
                .key("screen-island-card-step")
                .h(18.0)
                .px(6.0)
                .center_y()
                .radius(crate::theme::radius::PILL)
                .fill(k.c.text_base.alpha(0.08))
                .child(
                    text(format!("{}/{}", draft.step + 1, steps.len()))
                        .font(font(k, 12.0, 600.0))
                        .color(k.c.text_weak)
                        .max_lines(1),
                ),
        ),
        _ => None,
    };

    let pager = (total > 1).then(|| {
        row()
            .gap(2.0)
            .center_y()
            .child(
                icon_pill(
                    k,
                    "screen-island-card-prev",
                    tr("上一项"),
                    &crate::view::panels::icons::CHEVRON_LEFT,
                )
                .on_press(|island: &mut super::Island, tx: &mut rune::Tx| {
                    island.step_card(-1);
                    tx.wake_after(std::time::Duration::ZERO);
                }),
            )
            .child(
                text(format!("{}/{total}", index + 1))
                    .key("screen-island-card-count")
                    .font(font(k, 12.0, 500.0))
                    .color(k.c.text_weak)
                    .max_lines(1),
            )
            .child(
                icon_pill(
                    k,
                    "screen-island-card-next",
                    tr("下一项"),
                    &icons::CHEVRON_RIGHT,
                )
                .on_press(|island: &mut super::Island, tx: &mut rune::Tx| {
                    island.step_card(1);
                    tx.wake_after(std::time::Duration::ZERO);
                }),
            )
    });

    let collapse_btn = icon_pill(
        k,
        "screen-island-card-collapse",
        tr("收起"),
        &icons::CHEVRON_UP,
    )
    .on_press(|island: &mut super::Island, tx: &mut rune::Tx| {
        island.toggle_drawer();
        tx.wake_after(std::time::Duration::ZERO);
    });

    let header = row()
        .w_full()
        .min_h(24.0)
        .gap(6.0)
        .center_y()
        .child(
            rune::el()
                .size(6.0, 6.0)
                .radius(crate::theme::radius::PILL)
                .fill(dot_color)
                .a11y_hidden(),
        )
        .child(
            text(heading_label)
                .font(font(k, 12.0, 600.0))
                .color(k.c.text_weak)
                .max_lines(1)
                .min_w(0.0)
                .shrink()
                .truncate(),
        )
        .children(step_badge)
        .child(rune::el().grow(1.0).min_w(0.0).a11y_hidden())
        .children(pager)
        .child(collapse_btn);

    let content = match &item.kind {
        CardKind::Question { steps } => draw_question_body(k, item, steps, draft),
        CardKind::Approval {
            summary,
            detail,
            quick_approve,
            can_decide,
            expired,
            reject_label,
        } => draw_approval_body(
            k,
            item,
            summary,
            detail.as_deref(),
            *quick_approve,
            *can_decide,
            *expired,
            reject_label,
        ),
    };

    super::surface_shell(
        "screen-island-card",
        col()
            .w(width)
            .px(12.0)
            .py(10.0)
            .gap(8.0)
            .child(header)
            .child(content),
        view,
        k,
        crate::theme::radius::LG,
        None,
    )
    .hit()
    .on_hover_change(|island: &mut super::Island, inside, _| {
        island.hover[1] = inside;
    })
}

fn draw_question_body(
    k: &rune_kit::Kit,
    item: &ActionItem,
    steps: &[QuestionStep],
    draft: &CardDraft,
) -> El {
    let step_idx = draft.step.min(steps.len().saturating_sub(1));
    let Some(step) = steps.get(step_idx) else {
        return rune::el();
    };
    let count = steps.len();
    let instant = count == 1 && !step.multiple;
    let selected = draft
        .chosen
        .get(&step_idx)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let mut body = col().w_full().min_w(0.0).gap(8.0);
    if !step.prompt.is_empty() {
        let (prompt_el, urls) = crate::view::rich_links::selectable_text(
            &step.prompt,
            font(k, 13.0, 500.0),
            k.c.text_base,
            k,
        );
        body = body.child(
            prompt_el
                .key("screen-island-question-prompt")
                .max_lines(4)
                .on_link(|island: &mut super::Island, url, tx| {
                    island.open_url(url.to_owned());
                    tx.wake_after(std::time::Duration::ZERO);
                })
                .on_link_secondary(|island: &mut super::Island, url, _, tx| {
                    tx.copy(url.to_owned());
                    island.tap();
                    island.set_feedback(tr("已复制"));
                    tx.wake_after(std::time::Duration::ZERO);
                }),
        );
        if !urls.is_empty() {
            let multi = urls.len() > 1;
            let mut copy_row = row().w_full().min_w(0.0).ml(-6.0).gap(6.0).flex_wrap();
            for (i, url) in urls.into_iter().take(3).enumerate() {
                let label = if multi {
                    format!("{} {}", tr("复制链接"), i + 1)
                } else {
                    tr("复制链接")
                };
                let url_to_copy = url.clone();
                copy_row = copy_row.child(
                    row()
                        .key(format!("screen-island-copy-link-{i}"))
                        .role("button")
                        .label(label.clone())
                        .help(url)
                        .focusable(true)
                        .focus_halo(k, crate::theme::radius::SM)
                        .min_h(24.0)
                        .px(6.0)
                        .py(2.0)
                        .gap(6.0)
                        .center_y()
                        .radius(crate::theme::radius::SM)
                        .hover(crate::theme::hover_fill(k))
                        .press(k.c.pressed)
                        .child(
                            rune::icon(&icons::COPY, 13.0)
                                .color(k.c.text_weak)
                                .a11y_hidden(),
                        )
                        .child(text(label).font(font(k, 12.0, 400.0)).color(k.c.text_weak))
                        .on_press(move |island: &mut super::Island, tx: &mut rune::Tx| {
                            tx.copy(url_to_copy.clone());
                            island.tap();
                            island.set_feedback(tr("已复制"));
                            tx.wake_after(std::time::Duration::ZERO);
                        }),
                );
            }
            body = body.child(copy_row);
        }
    }

    if step.secret {
        body = body.child(
            row()
                .w_full()
                .px(10.0)
                .py(7.0)
                .gap(6.0)
                .center_y()
                .radius(crate::theme::radius::MD)
                .fill(k.c.text_base.alpha(0.05))
                .child(
                    rune::icon(&crate::view::panels::icons::VAULT, 13.0)
                        .color(k.c.text_weak)
                        .a11y_hidden(),
                )
                .child(
                    text(tr("安全密钥需在主窗口填写"))
                        .font(font(k, 12.0, 400.0))
                        .color(k.c.text_weak)
                        .max_lines(1)
                        .truncate(),
                ),
        );
    } else if step.command.is_some() {
        body = body.child(
            row()
                .w_full()
                .px(10.0)
                .py(7.0)
                .gap(6.0)
                .center_y()
                .radius(crate::theme::radius::MD)
                .fill(k.c.text_base.alpha(0.05))
                .child(
                    rune::icon(&icons::TERMINAL, 13.0)
                        .color(k.c.text_weak)
                        .a11y_hidden(),
                )
                .child(
                    text(tr("需在主窗口查看并在终端执行"))
                        .font(font(k, 12.0, 400.0))
                        .color(k.c.text_weak)
                        .max_lines(1)
                        .truncate(),
                ),
        );
    } else if !step.options.is_empty() {
        let mut chips = row().w_full().min_w(0.0).gap(6.0).flex_wrap();
        let overflow = step.options.len() > MAX_INLINE_OPTIONS;
        let visible_len = if overflow {
            MAX_INLINE_OPTIONS - 1
        } else {
            step.options.len()
        };
        for (opt_idx, option) in step.options.iter().take(visible_len).enumerate() {
            let is_chosen = selected.iter().any(|v| v == option);
            let opt_val = option.clone();
            let item_clone = item.clone();
            let chip_bg = if is_chosen {
                crate::theme::chosen_fill(k)
            } else {
                k.c.text_base.alpha(0.06)
            };
            let chip_border = if is_chosen {
                k.c.bg_accent.alpha(0.55)
            } else {
                k.c.border_base.alpha(0.6)
            };
            let chip = row()
                .key(format!("screen-island-option-{step_idx}-{opt_idx}"))
                .role(if step.multiple { "checkbox" } else { "button" })
                .label(option.clone())
                .focusable(true)
                .focus_halo(k, crate::theme::radius::MD)
                .min_h(28.0)
                .max_w(330.0)
                .px(10.0)
                .py(5.0)
                .gap(5.0)
                .center_y()
                .radius(crate::theme::radius::MD)
                .fill(chip_bg)
                .border(1.0, chip_border)
                .hover(if is_chosen {
                    crate::theme::chosen_fill(k)
                } else {
                    crate::theme::hover_fill(k)
                })
                .press(k.c.pressed)
                .children(is_chosen.then(|| {
                    rune::icon(&icons::CHECK, 13.0)
                        .color(k.c.text_accent)
                        .a11y_hidden()
                }))
                .child(
                    text(option.clone())
                        .font(font(k, 13.0, if is_chosen { 600.0 } else { 500.0 }))
                        .color(if is_chosen {
                            k.c.text_accent
                        } else {
                            k.c.text_base
                        })
                        .max_lines(2)
                        .wrap_anywhere(),
                )
                .on_press(move |island: &mut super::Island, tx: &mut rune::Tx| {
                    island.pick_option(&item_clone, step_idx, opt_val.clone());
                    tx.wake_after(std::time::Duration::ZERO);
                });
            chips = chips.child(chip);
        }
        if overflow {
            let more = step.options.len() - visible_len;
            let target = item.target();
            chips = chips.child(
                pill_button(
                    k,
                    "screen-island-option-more",
                    t("还有 {0} 项…", &[&more.to_string()]),
                    PillTone::Ghost,
                    false,
                )
                .on_press(move |island: &mut super::Island, tx: &mut rune::Tx| {
                    island.go(target.clone());
                    tx.wake_after(std::time::Duration::ZERO);
                }),
            );
        }
        body = body.child(chips);
    } else {
        body = body.child(
            text(tr("需要输入文字回答"))
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_weak)
                .max_lines(1),
        );
    }

    // Footer buttons
    let target = item.target();
    let mut footer = row().w_full().gap(6.0).center_y();
    if step.secret || step.command.is_some() || step.options.is_empty() {
        let skip_item = item.clone();
        let is_secret = step.secret;
        let is_terminal = step.command.is_some();
        footer = footer
            .child(rune::el().grow(1.0).min_w(0.0).a11y_hidden())
            .child(
                pill_button(
                    k,
                    "screen-island-question-skip",
                    tr("跳过"),
                    PillTone::Subtle,
                    false,
                )
                .on_press(move |island: &mut super::Island, tx: &mut rune::Tx| {
                    island.skip_question(&skip_item, is_secret);
                    tx.wake_after(std::time::Duration::ZERO);
                }),
            )
            .child(
                pill_button(
                    k,
                    "screen-island-question-open",
                    tr(if step.secret {
                        "前往填写"
                    } else if is_terminal {
                        "前往查看"
                    } else {
                        "前往回答"
                    }),
                    PillTone::Primary,
                    false,
                )
                .on_press(move |island: &mut super::Island, tx: &mut rune::Tx| {
                    island.go(target.clone());
                    tx.wake_after(std::time::Duration::ZERO);
                }),
            );
    } else {
        footer = footer
            .child(
                pill_button(
                    k,
                    "screen-island-question-open",
                    tr("打开对话"),
                    PillTone::Ghost,
                    false,
                )
                .on_press(move |island: &mut super::Island, tx: &mut rune::Tx| {
                    island.go(target.clone());
                    tx.wake_after(std::time::Duration::ZERO);
                }),
            )
            .child(rune::el().grow(1.0).min_w(0.0).a11y_hidden());

        let skip_item = item.clone();
        footer = footer.child(
            pill_button(
                k,
                "screen-island-question-skip",
                tr("跳过"),
                PillTone::Subtle,
                false,
            )
            .on_press(move |island: &mut super::Island, tx: &mut rune::Tx| {
                island.skip_question(&skip_item, false);
                tx.wake_after(std::time::Duration::ZERO);
            }),
        );

        if step_idx > 0 {
            footer = footer.child(
                pill_button(
                    k,
                    "screen-island-question-back",
                    tr("上一题"),
                    PillTone::Subtle,
                    false,
                )
                .on_press(|island: &mut super::Island, tx: &mut rune::Tx| {
                    island.step_question(-1);
                    tx.wake_after(std::time::Duration::ZERO);
                }),
            );
        }
        if step_idx + 1 < count {
            footer = footer.child(
                pill_button(
                    k,
                    "screen-island-question-next",
                    tr("下一题"),
                    PillTone::Primary,
                    false,
                )
                .on_press(|island: &mut super::Island, tx: &mut rune::Tx| {
                    island.step_question(1);
                    tx.wake_after(std::time::Duration::ZERO);
                }),
            );
        } else if !instant {
            let ready = draft.has_any_answer();
            let submit_label = if step.multiple && count == 1 && draft.selected_count(0) > 0 {
                format!("{} ({})", tr("发送"), draft.selected_count(0))
            } else {
                tr("发送")
            };
            let submit_item = item.clone();
            footer = footer.child(
                pill_button(
                    k,
                    "screen-island-question-submit",
                    submit_label,
                    PillTone::Primary,
                    !ready,
                )
                .on_press(move |island: &mut super::Island, tx: &mut rune::Tx| {
                    island.submit_question_draft(&submit_item);
                    tx.wake_after(std::time::Duration::ZERO);
                }),
            );
        }
    }

    body.child(footer)
}

#[allow(clippy::too_many_arguments)]
fn draw_approval_body(
    k: &rune_kit::Kit,
    item: &ActionItem,
    summary: &str,
    detail: Option<&str>,
    quick_approve: bool,
    can_decide: bool,
    expired: bool,
    reject_label: &str,
) -> El {
    let mut body = col().w_full().min_w(0.0).gap(4.0).child(
        text(summary.to_owned())
            .key("screen-island-approval-summary")
            .font(font(k, 13.0, 600.0))
            .color(k.c.text_base)
            .max_lines(2)
            .wrap_anywhere(),
    );
    if let Some(detail) = detail {
        body = body.child(
            text(detail.to_owned())
                .key("screen-island-approval-detail")
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_weak)
                .max_lines(2)
                .wrap_anywhere(),
        );
    }

    let target = item.target();
    let mut footer = row().w_full().pt(4.0).gap(6.0).center_y();
    if quick_approve {
        let reject_item = item.clone();
        let approve_item = item.clone();
        footer = footer
            .child(
                pill_button(
                    k,
                    "screen-island-approval-open",
                    tr("详情"),
                    PillTone::Ghost,
                    false,
                )
                .on_press(move |island: &mut super::Island, tx: &mut rune::Tx| {
                    island.go(target.clone());
                    tx.wake_after(std::time::Duration::ZERO);
                }),
            )
            .child(rune::el().grow(1.0).min_w(0.0).a11y_hidden())
            .child(
                pill_button(
                    k,
                    "screen-island-approval-reject",
                    reject_label.to_owned(),
                    PillTone::Subtle,
                    false,
                )
                .on_press(move |island: &mut super::Island, tx: &mut rune::Tx| {
                    island.decide_approval(&reject_item, false);
                    tx.wake_after(std::time::Duration::ZERO);
                }),
            )
            .child(
                pill_button(
                    k,
                    "screen-island-approval-allow",
                    tr("允许"),
                    PillTone::Primary,
                    false,
                )
                .on_press(move |island: &mut super::Island, tx: &mut rune::Tx| {
                    island.decide_approval(&approve_item, true);
                    tx.wake_after(std::time::Duration::ZERO);
                }),
            );
    } else {
        footer = footer.child(rune::el().grow(1.0).min_w(0.0).a11y_hidden());
        if can_decide && !expired {
            let reject_item = item.clone();
            footer = footer.child(
                pill_button(
                    k,
                    "screen-island-approval-reject",
                    reject_label.to_owned(),
                    PillTone::Subtle,
                    false,
                )
                .on_press(move |island: &mut super::Island, tx: &mut rune::Tx| {
                    island.decide_approval(&reject_item, false);
                    tx.wake_after(std::time::Duration::ZERO);
                }),
            );
        }
        footer = footer.child(
            pill_button(
                k,
                "screen-island-approval-open",
                tr("查看详情"),
                PillTone::Primary,
                false,
            )
            .on_press(move |island: &mut super::Island, tx: &mut rune::Tx| {
                island.go(target.clone());
                tx.wake_after(std::time::Duration::ZERO);
            }),
        );
    }

    body.child(footer)
}

#[derive(Clone, Copy)]
enum PillTone {
    Primary,
    Subtle,
    Ghost,
}

fn pill_button(
    k: &rune_kit::Kit,
    key: &'static str,
    label: String,
    tone: PillTone,
    disabled: bool,
) -> El {
    let (bg, ink, hover) = match tone {
        PillTone::Primary if !disabled => {
            (k.c.bg_accent, rune::Color::WHITE, k.c.bg_accent.alpha(0.88))
        }
        PillTone::Primary => (
            k.c.text_base.alpha(0.08),
            k.c.text_weak,
            k.c.text_base.alpha(0.08),
        ),
        PillTone::Subtle => (
            k.c.text_base.alpha(0.08),
            k.c.text_base,
            crate::theme::hover_fill(k),
        ),
        PillTone::Ghost => (
            rune::Color::TRANSPARENT,
            k.c.text_weak,
            crate::theme::hover_fill(k),
        ),
    };
    let btn = row()
        .key(key)
        .role("button")
        .label(label.clone())
        .focusable(!disabled)
        .focus_halo(k, crate::theme::radius::PILL)
        .h(24.0)
        .px(10.0)
        .center_y()
        .radius(crate::theme::radius::PILL)
        .fill(bg)
        .hover(hover)
        .press(k.c.pressed)
        .child(
            text(label)
                .font(font(k, 12.0, 600.0))
                .color(ink)
                .max_lines(1),
        );
    if disabled { btn.disabled(true) } else { btn }
}

fn icon_pill(k: &rune_kit::Kit, key: &'static str, label: String, icon: &'static rune::Icon) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .focus_halo(k, crate::theme::radius::PILL)
        .size(22.0, 22.0)
        .center()
        .radius(crate::theme::radius::PILL)
        .hover(crate::theme::hover_fill(k))
        .press(k.c.pressed)
        .child(rune::icon(icon, 13.0).color(k.c.text_weak).a11y_hidden())
}

/// Builds the main-window `Action::Answer` dispatch for a single chosen option or combined answers.
pub(super) fn answer_action(item: &ActionItem, answer: String, skip: bool) -> Action {
    Action::Answer {
        id: item.id.clone(),
        payload_hash: item.payload_hash.clone(),
        answer,
        secret: None,
        skip,
        bot: (!item.bot_id.is_empty()).then(|| item.bot_id.clone()),
    }
}

/// Builds the main-window `Action::Approve` dispatch for a low-risk approval or rejection.
pub(super) fn approve_action(item: &ActionItem, allow: bool) -> Action {
    Action::Approve {
        bot: item.bot_id.clone(),
        id: item.id.clone(),
        payload_hash: item.payload_hash.clone(),
        allow,
    }
}
