//! Persistent application update status, independent of chat and backend readiness.
use super::{font, line, tr};
use crate::model::{State, UpdateCommand, UpdateNotice};
use rune::{El, col, el, row, text};
use rune_kit::{ButtonVariant, ControlSize, Kit};

/// Version number, date, and notes (compact shipped-note indices or inline language maps).
pub(crate) type Release = (String, String, Vec<serde_json::Value>);

/// Category of a formal release announcement entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReleaseKind {
    Notice,
    Feature,
    Improvement,
    Fix,
}

struct ActiveReleaseNotes {
    language: String,
    summaries: std::collections::HashMap<String, String>,
    lines: Vec<(ReleaseKind, String)>,
}

static ACTIVE_NOTES: std::sync::Mutex<Option<ActiveReleaseNotes>> = std::sync::Mutex::new(None);

fn parse_version_number(version: &str) -> Option<Vec<u16>> {
    version
        .split('.')
        .map(|p| p.parse::<u16>().ok())
        .collect::<Option<Vec<_>>>()
}

pub(crate) fn release_history() -> &'static [Release] {
    static HISTORY: std::sync::OnceLock<Vec<Release>> = std::sync::OnceLock::new();
    HISTORY.get_or_init(|| {
        use serde_json::Value;
        let notes = genmubot_client_core::packed!("release-notes.json");
        let Ok(Value::Object(mut all)) = serde_json::from_str(&notes) else {
            return Vec::new();
        };
        let dates = all.remove("dates").unwrap_or_default();
        all.remove("summaries");
        let mut releases = Vec::new();
        for (version, entries) in all {
            let Value::Array(lines) = entries else {
                continue;
            };
            let Some(number) = parse_version_number(&version) else {
                continue;
            };
            if !lines.is_empty() {
                let day = dates[&version].as_str().unwrap_or_default().to_owned();
                releases.push((number, version, day, lines.len()));
            }
        }
        releases.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let mut next_index = 0u64;
        releases
            .into_iter()
            .map(|(_, version, day, count)| {
                let indices = (next_index..next_index + count as u64)
                    .map(Value::from)
                    .collect();
                next_index += count as u64;
                (version, day, indices)
            })
            .collect()
    })
}

fn classify_release_kind(item: &serde_json::Value, fallback_words: &str) -> ReleaseKind {
    match item["kind"].as_str() {
        Some("notice") => return ReleaseKind::Notice,
        Some("feature") => return ReleaseKind::Feature,
        Some("improvement") => return ReleaseKind::Improvement,
        Some("fix") => return ReleaseKind::Fix,
        _ => {}
    }
    let probe = item["zh"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback_words)
        .trim_start();
    const FIX_PREFIXES: &[&str] = &[
        "修复",
        "問題修復",
        "问题修复",
        "缺陷修复",
        "修正",
        "Bug",
        "bug",
        "Fix ",
        "Fixed ",
        "Fixes ",
    ];
    if FIX_PREFIXES.iter().any(|prefix| probe.starts_with(prefix)) {
        ReleaseKind::Fix
    } else {
        ReleaseKind::Feature
    }
}

fn load_release_notes_for(language: &str) -> ActiveReleaseNotes {
    use serde_json::Value;
    let notes = genmubot_client_core::packed!("release-notes.json");
    let Ok(Value::Object(mut all)) = serde_json::from_str(&notes) else {
        return ActiveReleaseNotes {
            language: language.to_owned(),
            summaries: std::collections::HashMap::new(),
            lines: Vec::new(),
        };
    };
    all.remove("dates");
    let mut summaries = std::collections::HashMap::new();
    if let Some(Value::Object(raw_summaries)) = all.remove("summaries") {
        for (version, entry) in raw_summaries {
            if version == "next" {
                continue;
            }
            let words = entry[language]
                .as_str()
                .or_else(|| entry["en"].as_str())
                .unwrap_or_default()
                .trim();
            if !words.is_empty() {
                summaries.insert(version, words.to_owned());
            }
        }
    }
    let mut releases = Vec::new();
    for (version, entries) in all {
        let Value::Array(items) = entries else {
            continue;
        };
        let Some(number) = parse_version_number(&version) else {
            continue;
        };
        if !items.is_empty() {
            releases.push((number, version, items));
        }
    }
    releases.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let mut lines = Vec::new();
    for (_, _, items) in releases {
        for item in items {
            let words = item[language]
                .as_str()
                .or_else(|| item["en"].as_str())
                .unwrap_or_default()
                .to_owned();
            let kind = classify_release_kind(&item, &words);
            lines.push((kind, words));
        }
    }
    ActiveReleaseNotes {
        language: language.to_owned(),
        summaries,
        lines,
    }
}

pub(crate) fn release_summary(version: &str, language: &str) -> Option<String> {
    let mut slot = ACTIVE_NOTES.lock().unwrap();
    if slot.as_ref().is_none_or(|cache| cache.language != language) {
        *slot = Some(load_release_notes_for(language));
    }
    slot.as_ref()
        .and_then(|cache| cache.summaries.get(version).cloned())
}

fn release_line_entry(item: &serde_json::Value, language: &str) -> (ReleaseKind, String) {
    if let Some(index) = item.as_u64() {
        let mut slot = ACTIVE_NOTES.lock().unwrap();
        if slot.as_ref().is_none_or(|cache| cache.language != language) {
            *slot = Some(load_release_notes_for(language));
        }
        return slot
            .as_ref()
            .and_then(|cache| cache.lines.get(index as usize))
            .cloned()
            .unwrap_or((ReleaseKind::Feature, String::new()));
    }
    let words = item[language]
        .as_str()
        .or(item["en"].as_str())
        .unwrap_or_default()
        .to_owned();
    let kind = classify_release_kind(item, &words);
    (kind, words)
}

#[cfg(test)]
fn release_line_text(item: &serde_json::Value, language: &str) -> String {
    release_line_entry(item, language).1
}

#[derive(Default)]
struct ReleaseSections {
    notices: Vec<String>,
    features: Vec<String>,
    improvements: Vec<String>,
    fixes: Vec<String>,
}

fn partition_release_entries(lines: &[serde_json::Value], language: &str) -> ReleaseSections {
    let mut out = ReleaseSections::default();
    for item in lines {
        let (kind, words) = release_line_entry(item, language);
        if words.trim().is_empty() {
            continue;
        }
        match kind {
            ReleaseKind::Notice => out.notices.push(words),
            ReleaseKind::Feature => out.features.push(words),
            ReleaseKind::Improvement => out.improvements.push(words),
            ReleaseKind::Fix => out.fixes.push(words),
        }
    }
    out
}

#[cfg(test)]
pub(crate) fn parse_releases(notes: &str) -> Vec<Release> {
    use serde_json::Value;
    let Ok(Value::Object(mut all)) = serde_json::from_str(notes) else {
        return Vec::new();
    };
    let dates = all.remove("dates").unwrap_or_default();
    all.remove("summaries");
    let mut releases = Vec::new();
    for (version, entries) in all {
        let Value::Array(lines) = entries else {
            continue;
        };
        let Some(number) = parse_version_number(&version) else {
            continue;
        };
        if !lines.is_empty() {
            let day = dates[&version].as_str().unwrap_or_default().to_owned();
            releases.push((number, (version, day, lines)));
        }
    }
    releases.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.0.cmp(&b.1.0)));
    releases.into_iter().map(|(_, release)| release).collect()
}

/// Keep the Bots centred between equal spaces. A download or retry fills only
/// the lower space, so changing status never displaces the animation.
pub(crate) fn startup(s: &State, k: &Kit, reduced: bool, (width, height): (f32, f32)) -> El {
    let bar = (width - 64.0).clamp(0.0, 280.0);
    let mut status = col().w(bar).h(0.0).grow(1.0).min_h(0.0).instant_changes();
    if s.startup_update {
        let progress = |value| {
            super::parts::progress(k, value, k.c.bg_accent, tr("软件更新"))
                .key("startup-update-bar")
        };
        status = status
            .key("startup-update")
            .transition(rune::Transition::none())
            .role("status")
            .label(tr("软件更新"))
            .children(match &s.update_notice {
                None | Some(UpdateNotice::Checking) => None,
                Some(UpdateNotice::Downloading(_)) => {
                    Some(progress(f32::from(s.update_percent) / 100.0))
                }
                Some(UpdateNotice::Ready(_) | UpdateNotice::Installing(_)) => Some(progress(1.0)),
                Some(UpdateNotice::Failed(_)) => content(s, k, bar),
            });
    }
    let canvas = col()
        .key("startup-surface")
        .transition(rune::Transition::none())
        .w_full()
        .h_full();
    crate::theme::desktop_canvas(canvas, s, k, [width, height]).child(
        col()
            .w_full()
            .h_full()
            .items_center()
            .gap(12.0)
            .child(el().h(0.0).grow(1.0))
            .child(super::parts::bot_dots(s, k, reduced))
            .child(status),
    )
}

pub(super) fn notice(s: &State, k: &Kit, width: f32, reduced: bool) -> Option<El> {
    let body = content(s, k, width).or_else(|| super::old_data::card(s, k, width))?;
    Some(
        crate::theme::surface(body, s, k, 15)
            .key("desktop-update-notice")
            .transition(super::motion::overlay_transition(
                rune::Transition::opacity(),
                false,
                reduced,
            )),
    )
}

pub(super) fn unhidden(s: &State) -> bool {
    s.panel.is_none()
        || matches!(
            s.context_menu,
            Some(super::context_menu::Target::Card { news: true, .. })
        )
}

pub(super) fn notice_dismissed(s: &State) -> bool {
    !s.startup_update && s.update_notice.is_some() && s.update_notice == s.dismissed_update
}

/// True when an active (non-dismissed) update notice is currently shown.
pub(super) fn notice_visible(s: &State) -> bool {
    s.update_notice.is_some() && !notice_dismissed(s)
}

pub(crate) fn news_visible(s: &State) -> bool {
    !s.startup_update
        && s.fatal.is_none()
        && !s.onboarding.active()
        && !notice_visible(s)
        && unhidden(s)
        && s.release_notes.is_some()
}

/// Inside an existing glass sheet, keep its material and only add the controls.
pub(super) fn content(s: &State, k: &Kit, width: f32) -> Option<El> {
    if notice_dismissed(s) {
        return None;
    }
    let status = match s.update_notice.as_ref() {
        Some(status) => status,
        None if s.startup_update => &UpdateNotice::Checking,
        None => return None,
    };
    let (title, detail, action) = match status {
        UpdateNotice::Checking => (tr("正在检查更新…"), None, None),
        UpdateNotice::Downloading(version) => (
            genmubot_client_core::i18n::t("正在下载 {0}…", &[version]),
            None,
            None,
        ),
        UpdateNotice::Ready(version) if s.startup_update => (
            genmubot_client_core::i18n::t("正在准备更新到 {0}…", &[version]),
            None,
            None,
        ),
        UpdateNotice::Ready(version) => (
            genmubot_client_core::i18n::t("{0} 已下载", &[version]),
            tasks_running(s).then(|| tr("重启将停止正在运行的任务")),
            Some((tr("重启更新"), UpdateCommand::Restart)),
        ),
        UpdateNotice::Installing(version) => (
            genmubot_client_core::i18n::t("正在准备更新到 {0}…", &[version]),
            None,
            None,
        ),
        UpdateNotice::Failed(error) => (
            tr("更新失败"),
            Some(tr(error)),
            Some((tr("重试"), UpdateCommand::Check)),
        ),
    };
    let mut words = col().grow(1.0).min_w(0.0).gap(2.0).child(
        text(title)
            .font(font(k, 13.0, 500.0).lh(line(k, 20.0)))
            .color(k.c.text_base)
            .wrap_anywhere()
            .max_lines(2),
    );
    if let Some(detail) = detail {
        words = words.child(
            text(detail)
                .key("desktop-update-detail")
                .font(font(k, 12.0, 400.0).lh(line(k, 18.0)))
                .color(k.c.text_muted)
                .selectable(true)
                .wrap_anywhere()
                // The startup gate is narrow; a third line keeps long translations whole.
                .max_lines(if s.startup_update { 3 } else { 2 }),
        );
    }
    // The startup gate draws its own bar.
    if !s.startup_update && matches!(status, UpdateNotice::Downloading(_)) {
        words = words.child(super::parts::progress(
            k,
            f32::from(s.update_percent.min(100)) / 100.0,
            k.c.bg_accent,
            tr("软件更新"),
        ));
    }
    // The startup gate is too narrow to set a retry key beside a long reason; it goes under it.
    let mut content = if s.startup_update {
        col().items_center().child(words.w_full().items_center())
    } else {
        row().center_y().child(words)
    }
    .w(width)
    .min_h(52.0)
    .padding(12.0)
    .gap(12.0);
    if let Some((label, command)) = action {
        content = content.child(
            crate::theme::Button::new(label)
                .variant(ButtonVariant::Submit)
                .control_size(ControlSize::Regular)
                .disabled(s.update_command.is_some())
                .on_press(move |s: &mut State| {
                    let current = matches!(
                        (&s.update_notice, command),
                        (Some(UpdateNotice::Ready(_)), UpdateCommand::Restart)
                            | (Some(UpdateNotice::Failed(_)), UpdateCommand::Check)
                    );
                    if current
                        && !(s.startup_update && command == UpdateCommand::Restart)
                        && s.update_command.is_none()
                    {
                        s.update_command = Some(command);
                    }
                })
                .build(k)
                .key("desktop-update-action"),
        );
    }
    let dismissible = !s.startup_update
        && matches!(
            status,
            UpdateNotice::Downloading(_) | UpdateNotice::Ready(_) | UpdateNotice::Failed(_)
        );
    if dismissible {
        content = content.child(super::icon_button_off(
            "desktop-update-dismiss",
            tr("稍后"),
            &super::icons::X,
            28.0,
            k,
            s.update_command.is_some(),
            |s: &mut State| {
                s.dismissed_update = s.update_notice.clone();
            },
        ));
    }
    Some(
        content
            .key("desktop-update-content")
            .role("status")
            .label(tr("软件更新")),
    )
}

pub(super) fn close_news(s: &mut State) -> bool {
    let shown = s.panel.is_none() && news_visible(s);
    shown && s.release_notes.take().is_some()
}

fn history_line(k: &Kit, words: String) -> El {
    let prefix = "· ";
    let line_text = format!("{prefix}{words}");
    let mut copy = text(line_text)
        .font(font(k, 12.0, 400.0).lh(line(k, 18.5)))
        .color(k.c.text_muted)
        .selectable(true)
        .wrap_anywhere();
    if let Some(lead_end) = release_lead_end(&words) {
        copy = copy.spans(vec![
            rune::text::Span::new(prefix.len(), prefix.len() + lead_end)
                .weight(500.0)
                .color(k.c.text_base),
        ]);
    }
    copy
}

pub(super) fn release_history_rows(
    k: &Kit,
    lines: &[serde_json::Value],
    language: &str,
) -> Vec<El> {
    let grouped = partition_release_entries(lines, language);
    let groups = [
        ("升级提示", grouped.notices),
        ("新增功能", grouped.features),
        ("体验优化", grouped.improvements),
        ("问题修复", grouped.fixes),
    ];
    let mut rows = Vec::new();
    for (label, items) in groups {
        if items.is_empty() {
            continue;
        }
        let top_gap = if rows.is_empty() { 2.0 } else { 5.0 };
        rows.push(
            text(tr(label))
                .font(font(k, 12.0, 600.0).lh(line(k, 16.0)))
                .color(k.c.text_weak)
                .mt(top_gap),
        );
        rows.extend(items.into_iter().map(|words| history_line(k, words)));
    }
    rows
}

/// Outer inset of the release-notes popup card, matching [`super::confirm_dialog`].
const NEWS_CARD_PAD: f32 = 20.0;
/// Maximum desktop width of the release-notes popup card.
const NEWS_CARD_MAX_WIDTH: f32 = 540.0;
/// Maximum desktop height of the release-notes popup card before its body scrolls.
const NEWS_CARD_MAX_HEIGHT: f32 = 620.0;
/// Minimum height of the release-notes popup card so short updates still feel balanced.
const NEWS_CARD_MIN_HEIGHT: f32 = 180.0;
/// Bullet marker column width + gap for hanging-indent release items.
const NEWS_BULLET_INSET: f32 = 16.0;
/// Horizontal inset inside each grouped release-notes section card.
const NEWS_SECTION_PAD_X: f32 = 14.0;
/// Vertical padding of each section card's header band.
const NEWS_SECTION_HEAD_PAD_Y: f32 = 10.0;
/// Vertical padding of each section card's item list.
const NEWS_SECTION_BODY_PAD_Y: f32 = 11.0;
/// Vertical gap between items inside a section card.
const NEWS_SECTION_ITEM_GAP: f32 = 9.0;
/// Vertical gap between the Updates and Bug Fixes section cards.
const NEWS_SECTION_GAP: f32 = 12.0;

fn release_date(version: &str) -> Option<&'static str> {
    release_history()
        .iter()
        .find(|(v, _, _)| v == version)
        .map(|(_, day, _)| day.as_str())
        .filter(|day| !day.is_empty())
}

/// Byte end of a concise lead phrase (`Title: detail`, with an ASCII or full-width colon) so
/// dense release entries scan cleanly at a glance.
pub(crate) fn release_lead_end(words: &str) -> Option<usize> {
    let (delim_idx, delim_len) = words
        .find('：')
        .map(|idx| (idx, '：'.len_utf8()))
        .or_else(|| words.find(": ").map(|idx| (idx, 1)))?;
    let lead = words[..delim_idx].trim();
    let rest = words[delim_idx + delim_len..].trim();
    if lead.is_empty()
        || rest.is_empty()
        || lead.chars().count() > 64
        || lead.contains('。')
        || lead.contains(". ")
    {
        return None;
    }
    Some(delim_idx + delim_len)
}

fn news_body_style(k: &Kit) -> rune::TextStyle {
    font(k, 13.0, 400.0).lh(line(k, 21.0))
}

fn news_section_heading_style(k: &Kit) -> rune::TextStyle {
    font(k, 13.0, 600.0).lh(line(k, 18.0))
}

fn news_item(k: &Kit, words: String, bullet_color: rune::Color) -> El {
    let body_style = news_body_style(k);
    let mut copy = text(words.clone())
        .font(body_style)
        .color(k.c.text_weak)
        .grow(1.0)
        .min_w(0.0)
        .selectable(true)
        .wrap_anywhere();
    if let Some(lead_end) = release_lead_end(&words) {
        copy = copy.spans(vec![
            rune::text::Span::new(0, lead_end)
                .weight(500.0)
                .color(k.c.text_base),
        ]);
    }
    row()
        .w_full()
        .gap(8.0)
        .child(
            text("•")
                .font(font(k, 13.0, 600.0).lh(line(k, 21.0)))
                .color(bullet_color)
                .a11y_hidden(),
        )
        .child(copy)
}

fn news_section(
    k: &Kit,
    key: &'static str,
    icon: &'static rune::Icon,
    title: String,
    accent: rune::Color,
    items: &[String],
) -> El {
    let header = row()
        .w_full()
        .px(NEWS_SECTION_PAD_X)
        .py(NEWS_SECTION_HEAD_PAD_Y)
        .gap(7.0)
        .center_y()
        .child(rune::icon(icon, 14.0).color(accent).a11y_hidden())
        .child(
            text(title)
                .role("heading")
                .font(news_section_heading_style(k))
                .color(k.c.text_base),
        );
    let body = col()
        .w_full()
        .px(NEWS_SECTION_PAD_X)
        .py(NEWS_SECTION_BODY_PAD_Y)
        .gap(NEWS_SECTION_ITEM_GAP)
        .children(
            items
                .iter()
                .cloned()
                .map(|words| news_item(k, words, accent)),
        );
    crate::theme::card(k)
        .key(key)
        .child(header)
        .child(crate::theme::hairline(k))
        .child(body)
}

fn news_card_height(
    s: &State,
    k: &Kit,
    title: &str,
    subtitle: Option<&str>,
    sections: &[&[String]],
    width: f32,
    view_height: f32,
) -> f32 {
    let measure = |words: &str, style, room: f32| {
        let wrap = rune::text::RichLayoutOptions::new().wrap_anywhere();
        rune::text::measure_with(words, &[], style, Some(room.max(1.0)), wrap).1
    };
    let inner_w = (width - 2.0 * NEWS_CARD_PAD).max(1.0);
    // Reserve space for the 28pt close button + 8pt gap in the header row.
    let title_w = (inner_w - 36.0).max(1.0);
    let title_h = measure(title, crate::theme::title_font(s, k), title_w);
    let subtitle_h = subtitle.map_or(0.0, |sub| {
        3.0 + measure(sub, font(k, 12.0, 400.0).lh(line(k, 18.5)), title_w)
    });
    let header_h = (title_h + subtitle_h).max(28.0);
    let section_inner_w = (inner_w - 2.0 * NEWS_SECTION_PAD_X).max(1.0);
    let item_w = (section_inner_w - NEWS_BULLET_INSET).max(1.0);
    let body_style = news_body_style(k);
    let heading_h = 2.0 * NEWS_SECTION_HEAD_PAD_Y + line(k, 18.0);
    let section_height = |items: &[String]| -> f32 {
        if items.is_empty() {
            return 0.0;
        }
        let body_h: f32 = items
            .iter()
            .map(|words| measure(words, body_style, item_w))
            .sum::<f32>()
            + items.len().saturating_sub(1) as f32 * NEWS_SECTION_ITEM_GAP;
        heading_h + 1.0 + 2.0 * NEWS_SECTION_BODY_PAD_Y + body_h
    };
    let active: Vec<f32> = sections
        .iter()
        .filter(|items| !items.is_empty())
        .map(|items| section_height(items))
        .collect();
    let sections_h =
        active.iter().sum::<f32>() + active.len().saturating_sub(1) as f32 * NEWS_SECTION_GAP;
    // Outer padding + header + 14pt gap + sections + 4pt shadow clearance + 16pt footer margin + 32pt footer buttons + slack.
    let wanted = 2.0 * NEWS_CARD_PAD + header_h + 14.0 + sections_h + 4.0 + 16.0 + 32.0 + 6.0;
    let margin = if view_height < NEWS_CARD_MIN_HEIGHT + 64.0 {
        32.0
    } else {
        64.0
    };
    let cap = (view_height - margin).clamp(0.0, NEWS_CARD_MAX_HEIGHT);
    wanted.clamp(NEWS_CARD_MIN_HEIGHT.min(cap), cap)
}

/// Release notes: centered popup card shown once after an update until closed.
/// Yields to startup updates, pending update notices, and other open modal panels.
pub(super) fn news_layer(s: &State, k: &Kit, view: [f32; 2], reduced: bool) -> Vec<El> {
    if !news_visible(s) {
        return Vec::new();
    }
    let Some((version, lines)) = s.release_notes.as_ref() else {
        return Vec::new();
    };
    let language = genmubot_client_core::i18n::current();
    let title = genmubot_client_core::i18n::t("Genmubot {0} 更新说明", &[version]);
    let date = release_date(version).map(|day| {
        chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d")
            .map_or_else(|_| day.to_owned(), |d| super::day(s, d))
    });
    let summary = release_summary(version, language);
    let subtitle = match (date, summary) {
        (Some(day), Some(sum)) => Some(format!("{day} · {sum}")),
        (Some(day), None) => Some(day),
        (None, Some(sum)) => Some(sum),
        (None, None) => None,
    };
    let grouped = partition_release_entries(lines, language);

    let mut heading = col().grow(1.0).min_w(0.0).gap(3.0).child(
        text(title.clone())
            .role("heading")
            .font(crate::theme::title_font(s, k))
            .color(k.c.text_base)
            .wrap_anywhere(),
    );
    if let Some(sub) = subtitle.as_deref() {
        heading = heading.child(
            text(sub)
                .font(font(k, 12.0, 400.0).lh(line(k, 18.5)))
                .color(k.c.text_muted)
                .wrap_anywhere(),
        );
    }
    let close = super::round_icon_button(
        "release-notes-close",
        tr("关闭更新说明"),
        &super::icons::X,
        28.0,
        k,
        |s| s.release_notes = None,
    );
    let header = row().w_full().gap(8.0).child(heading).child(close);

    let mut sections = Vec::with_capacity(4);
    if !grouped.notices.is_empty() {
        sections.push(news_section(
            k,
            "release-notes-section-notices",
            &super::icons::TRIANGLE_ALERT,
            tr("升级提示"),
            crate::theme::status(k.dark, crate::theme::Kind::Warning).fill,
            &grouped.notices,
        ));
    }
    if !grouped.features.is_empty() {
        sections.push(news_section(
            k,
            "release-notes-section-features",
            &super::icons::SPARKLES,
            tr("新增功能"),
            k.c.text_accent,
            &grouped.features,
        ));
    }
    if !grouped.improvements.is_empty() {
        sections.push(news_section(
            k,
            "release-notes-section-improvements",
            &super::icons::ZAP,
            tr("体验优化"),
            crate::theme::status(k.dark, crate::theme::Kind::Info).fill,
            &grouped.improvements,
        ));
    }
    if !grouped.fixes.is_empty() {
        sections.push(news_section(
            k,
            "release-notes-section-fixes",
            &super::panels::icons::SHIELD_CHECK,
            tr("问题修复"),
            crate::theme::status(k.dark, crate::theme::Kind::Success).fill,
            &grouped.fixes,
        ));
    }

    let list = super::parts::bare_scrollbar(
        k,
        col()
            .key("release-notes-scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .pb(4.0)
            .gap(NEWS_SECTION_GAP)
            .scroll(rune::ScrollSpec {
                stick_bottom: false,
            })
            .children(sections),
    )
    .w_full()
    .grow(1.0)
    .min_h(0.0);

    let footer = row()
        .w_full()
        .mt(16.0)
        .gap(8.0)
        .justify_between()
        .center_y()
        .child(
            crate::theme::Button::new(tr("查看完整更新日志"))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .on_press(|s: &mut State| {
                    s.release_notes = None;
                    super::panels::open(s, "about", Some("/settings"));
                })
                .build(k)
                .key("release-notes-history"),
        )
        .child(
            crate::theme::Button::new(tr("知道了"))
                .variant(ButtonVariant::Submit)
                .control_size(ControlSize::Regular)
                .on_press(|s: &mut State| {
                    s.release_notes = None;
                })
                .build(k)
                .key("release-notes-ack")
                .default_button(),
        );

    let card = col()
        .w_full()
        .h_full()
        .padding(NEWS_CARD_PAD)
        .child(header)
        .child(col().w_full().grow(1.0).min_h(0.0).mt(14.0).child(list))
        .child(footer)
        .on_secondary_press(|s: &mut State, at, tx| {
            let target = super::context_menu::Target::Card {
                selected: super::context_menu::selection(tx),
                link: None,
                news: true,
            };
            super::context_menu::open(s, target, at)
        });

    if super::popout::in_prompt(s) {
        return vec![
            card.key("release-notes")
                .role("dialog")
                .label(title)
                .window_drag(),
        ];
    }
    let w = NEWS_CARD_MAX_WIDTH.min((view[0] - 32.0).max(0.0));
    let h = news_card_height(
        s,
        k,
        &title,
        subtitle.as_deref(),
        &[
            &grouped.notices,
            &grouped.features,
            &grouped.improvements,
            &grouped.fixes,
        ],
        w,
        view[1],
    );
    let [shade, probe, sheet] = super::panels::modal_layer(
        s,
        k,
        card,
        super::panels::ModalShell {
            shade_key: Some("release-notes-shade"),
            sheet_key: "release-notes",
            role: "dialog",
            label: tr("更新说明"),
            width: w,
            height: h,
            fixed_height: true,
        },
        "release-notes",
        view,
        reduced,
        |s: &mut State| {
            s.release_notes = None;
        },
    );
    vec![
        shade,
        probe,
        sheet.on_pointer_move_local(super::track_window_pointer),
    ]
}

fn tasks_running(s: &State) -> bool {
    s.running
        || s.bots.iter().any(|bot| {
            bot["can_change_provider"] == false || bot["queued_count"].as_u64().unwrap_or(0) > 0
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Action;
    use rune::{Env, Ime, Runtime};
    use serde_json::json;

    fn window(notice: Option<UpdateNotice>, width: f32) -> Runtime<State> {
        let state = State {
            fixture: true,
            ready: true,
            selected: Some("main".into()),
            bots: vec![json!({"id":"main","name":"Main Bot","main":true})],
            update_notice: notice,
            ..State::default()
        };
        render(state, width)
    }

    fn render(state: State, width: f32) -> Runtime<State> {
        let mut rt = Runtime::new(
            state,
            crate::view::view,
            (width, 800.0),
            Env::new(false, 1.0),
        );
        rt.on_key = Some(crate::view::window_key);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    fn startup_window(notice: Option<UpdateNotice>, width: f32) -> Runtime<State> {
        render(
            State {
                fixture: true,
                ready: true,
                startup_update: true,
                onboarding: crate::onboarding::Onboarding::desktop(),
                selected: Some("main".into()),
                panel: Some("settings".into()),
                bots: vec![json!({"id":"main","name":"Main Bot","main":true})],
                update_notice: notice,
                ..State::default()
            },
            width,
        )
    }

    #[test]
    fn startup_updates_replace_setup_and_workbench_with_no_skip_or_restart_action() {
        for width in [390.0, 1180.0] {
            for notice in [
                None,
                Some(UpdateNotice::Checking),
                Some(UpdateNotice::Downloading("0.3.5".into())),
                Some(UpdateNotice::Ready("0.3.5".into())),
                Some(UpdateNotice::Installing("0.3.5".into())),
                Some(UpdateNotice::Failed("Update request timed out".into())),
            ] {
                let failed = matches!(&notice, Some(UpdateNotice::Failed(_)));
                let rt = startup_window(notice, width);
                assert!(rt.find("startup-update").is_some());
                assert!(rt.find("onboarding-viewport").is_none());
                assert!(rt.find("onboarding-skip").is_none());
                assert!(rt.find("workbench-canvas").is_none());
                assert!(rt.find("composer").is_none());
                assert!(rt.find("settings-modal").is_none());
                assert_eq!(rt.find("desktop-update-action").is_some(), failed);
                assert!(rt.state.update_command.is_none());
                let elements = rt.elements();
                let card = elements
                    .iter()
                    .find(|e| e.key.as_deref() == Some("startup-update"))
                    .unwrap();
                assert!(card.rect[0] >= 0.0 && card.rect[0] + card.rect[2] <= width + 0.5);
            }
        }
    }

    #[test]
    fn startup_keeps_the_same_bots_and_canvas_from_check_to_connection() {
        for (width, reduced) in [(390.0, true), (1180.0, false)] {
            let mut rt = startup_window(Some(UpdateNotice::Checking), width);
            rt.set_system_reduced_motion(reduced);
            rt.set_viewport((width, 500.0), 1.0);
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let bots = |rt: &Runtime<State>| {
                rt.elements()
                    .into_iter()
                    .filter_map(|e| {
                        let key = e.key?;
                        key.strip_prefix("character-")?.parse::<u32>().ok()
                    })
                    .collect::<Vec<_>>()
            };
            let first = bots(&rt);
            assert_eq!(first.len(), 3);
            for (notice, percent, progress) in [
                (Some(UpdateNotice::Checking), 0, false),
                (Some(UpdateNotice::Downloading("0.3.5".into())), 10, true),
                (Some(UpdateNotice::Downloading("0.3.5".into())), 55, true),
                (
                    Some(UpdateNotice::Failed("Network error".into())),
                    55,
                    false,
                ),
                (Some(UpdateNotice::Checking), 55, false),
                (Some(UpdateNotice::Ready("0.3.5".into())), 100, true),
                (Some(UpdateNotice::Installing("0.3.5".into())), 100, true),
                (None, 100, false),
            ] {
                rt.update(move |s, _| {
                    s.startup_update = notice.is_some();
                    s.update_notice = notice;
                    s.update_percent = percent;
                });
                // Inspect the first frame, before any layout or exit animation can settle.
                rt.frame(0.0);
                let elements = rt.elements();
                let bars = elements.iter().filter(|e| e.role == "progressbar").count();
                assert_eq!(bars, usize::from(progress), "{:?}", rt.state.update_notice);
                assert_eq!(bots(&rt), first);
                assert_eq!(rt.find("startup-bots"), Some((width * 0.5, 250.0)));
                assert_eq!(rt.find("aurora"), Some((width * 0.5, 250.0)));
                assert!(rt.find("composer").is_none());
                assert!(rt.find("desktop-update-notice").is_none());
            }
            rt.update(|s, _| {
                s.onboarding = Default::default();
                s.panel = None;
            });
            rt.frame(0.0);
            assert!(rt.find("startup-bots").is_none());
            assert!(rt.find("composer").is_some());
        }
    }

    #[test]
    fn startup_opens_a_saved_workspace_directly_but_only_after_the_check() {
        let mut rt = startup_window(Some(UpdateNotice::Checking), 1180.0);
        rt.update(|s, _| {
            s.snapshot_preview = true;
            s.ready = false;
            s.panel = None;
        });
        rt.frame(0.0);
        assert!(rt.find("startup-bots").is_some());
        assert!(rt.find("workbench-canvas").is_none());

        rt.update(|s, _| {
            s.startup_update = false;
            s.update_notice = None;
        });
        rt.frame(0.0);
        assert!(rt.find("startup-bots").is_none());
        let elements = rt.elements();
        for key in ["workbench-canvas", "aurora", "composer"] {
            let element = elements
                .iter()
                .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
                .unwrap();
            assert_eq!(element.opacity, 1.0, "{key}");
        }
        assert!(rt.state.snapshot_preview);
    }

    #[test]
    fn failed_startup_update_retries_once_without_releasing_the_gate() {
        let mut rt = startup_window(
            Some(UpdateNotice::Failed(
                "Update server returned HTTP 503".into(),
            )),
            390.0,
        );
        let (x, y) = rt.find("desktop-update-action").unwrap();
        for _ in 0..2 {
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
        }
        assert_eq!(rt.state.update_command, Some(UpdateCommand::Check));
        assert!(rt.state.startup_update);
        assert!(rt.state.actions.is_empty());
        assert!(rt.find("onboarding-viewport").is_none());
        assert!(rt.find("composer").is_none());
        rt.update(|s, _| {
            s.startup_update = false;
            s.update_notice = None;
            s.update_command = None;
        });
        rt.frame(0.0);
        assert!(rt.find("startup-update").is_none());
        assert!(rt.find("startup-bots").is_some());
        assert!(rt.find("desktop-update-action").is_none());
    }

    #[test]
    fn the_narrow_startup_gate_gives_a_long_failure_reason_a_third_line() {
        let long = "Update gerade nicht abrufbar. Versuch es später. ".repeat(4);
        let height = |rt: &Runtime<State>| {
            let elements = rt.elements();
            let detail = elements
                .iter()
                .find(|e| e.key.as_deref() == Some("desktop-update-detail"))
                .unwrap();
            detail.rect[3]
        };
        let gate = startup_window(Some(UpdateNotice::Failed(long.clone())), 390.0);
        let card = window(Some(UpdateNotice::Failed(long)), 390.0);
        assert!(height(&gate) > height(&card) * 1.4);
    }

    #[test]
    fn the_startup_gate_puts_its_retry_key_under_the_reason() {
        let rt = startup_window(Some(UpdateNotice::Failed("x".into())), 390.0);
        let elements = rt.elements();
        let rect = |key: &str| {
            elements
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap()
                .rect
        };
        let (detail, retry) = (rect("desktop-update-detail"), rect("desktop-update-action"));
        assert!(retry[1] >= detail[1] + detail[3], "{retry:?} {detail:?}");
    }

    #[test]
    fn downloaded_update_is_visible_without_settings_and_one_press_requests_restart() {
        for width in [390.0, 1180.0] {
            let mut rt = window(Some(UpdateNotice::Ready("0.3.3".into())), width);
            assert!(rt.find("desktop-update-notice").is_some());
            assert!(rt.find("composer").is_some());
            let elements = rt.elements();
            let update = elements
                .iter()
                .find(|e| e.key.as_deref() == Some("desktop-update-notice"))
                .unwrap();
            assert!(update.rect[0] >= 0.0 && update.rect[0] + update.rect[2] <= width + 0.5);
            let (x, y) = rt.find("desktop-update-action").unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
            assert_eq!(rt.state.update_command, Some(UpdateCommand::Restart));
            assert!(
                rt.state.actions.is_empty(),
                "updating does not dispatch a model or backend action"
            );
        }
    }

    #[test]
    fn automatic_download_and_failures_keep_chat_available_and_offer_only_valid_actions() {
        let mut rt = window(Some(UpdateNotice::Downloading("0.3.3".into())), 1180.0);
        assert!(rt.find("desktop-update-notice").is_some());
        assert!(rt.find("desktop-update-action").is_none());
        // The download shows how far it is and can be put away like the other notices.
        let bars = rt
            .elements()
            .iter()
            .filter(|e| e.role == "progressbar")
            .count();
        assert_eq!(bars, 1);
        assert!(rt.find("desktop-update-dismiss").is_some());

        let draft = "继续对话";
        let (x, y) = rt.find("composer-input/scroll/input").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.ime(Ime::Commit(draft.into()));
        rt.frame(0.0);
        assert_eq!(rt.state.composer.text, draft);
        assert!(rt.find("send").is_some());

        rt.update(|s, _| {
            s.update_notice = Some(UpdateNotice::Failed(
                "Update server returned HTTP 503".into(),
            ))
        });
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("desktop-update-detail").is_some());
        let (x, y) = rt.find("send").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(matches!(
            rt.state.actions.pop(),
            Some(Action::Send { bot, sent, .. }) if bot == "main" && sent == draft
        ));
        assert!(rt.state.update_command.is_none());

        let (x, y) = rt.find("desktop-update-action").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.update_command, Some(UpdateCommand::Check));
        assert!(rt.state.actions.is_empty());
        rt.update(|s, _| {
            s.update_notice = None;
            s.update_command = None;
        });
        rt.frame(0.0);
        assert!(rt.find("desktop-update-notice").is_none());
    }

    #[test]
    fn update_notice_stays_above_expanded_composer_without_moving_send() {
        for width in [390.0, 1180.0] {
            let mut rt = window(None, width);
            rt.update(|s, _| s.composer_height = Some(260.0));
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let before = rt
                .elements()
                .iter()
                .find(|e| e.key.as_deref() == Some("composer"))
                .unwrap()
                .rect;
            rt.update(|s, _| s.update_notice = Some(UpdateNotice::Ready("0.3.3".into())));
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let elements = rt.elements();
            let composer = elements
                .iter()
                .find(|e| e.key.as_deref() == Some("composer"))
                .unwrap();
            let notice = elements
                .iter()
                .find(|e| e.key.as_deref() == Some("desktop-update-notice"))
                .unwrap();
            assert_eq!(composer.rect, before);
            assert!(notice.rect[1] + notice.rect[3] <= composer.rect[1] + 0.5);
        }
    }

    #[test]
    fn release_notes_show_until_closed_and_yield_to_a_pending_update() {
        let mut state = window(None, 1180.0).state;
        state.release_notes = Some((
            "0.6.8".into(),
            vec![json!({"zh":"一","ja":"一","en":"One"}), json!({"zh":"二"})],
        ));
        let mut rt = render(state, 1180.0);
        assert!(rt.find("release-notes").is_some());
        assert!(rt.find("release-notes-shade").is_some());
        assert!(rt.find("desktop-update-notice").is_none());
        assert!(rt.find("composer").is_some());
        // Popup card is centered inside the window rather than docked above the composer.
        let elements = rt.elements();
        let card = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("release-notes"))
            .unwrap();
        let center_x = card.rect[0] + card.rect[2] * 0.5;
        let center_y = card.rect[1] + card.rect[3] * 0.5;
        assert!((center_x - 590.0).abs() < 2.0, "card rect: {:?}", card.rect);
        assert!((center_y - 400.0).abs() < 2.0, "card rect: {:?}", card.rect);
        // The round close key's hover face is round too, not a square inside the circle.
        let (x, y) = rt.find("release-notes-close").unwrap();
        rt.pointer_move(x, y);
        for _ in 0..8 {
            rt.frame(0.05);
        }
        let key = rt.presented("release-notes-close").unwrap().0;
        let faces: Vec<[f32; 4]> = rt
            .instances
            .iter()
            .filter(|inst| {
                let [x, y, w, h] = inst.rect;
                inst.params[1] != rune::render::KIND_GLYPH
                    && w >= key[2] - 0.5
                    && h >= key[3] - 0.5
                    && (x + w * 0.5 - (key[0] + key[2] * 0.5)).abs() < 1.0
                    && (y + h * 0.5 - (key[1] + key[3] * 0.5)).abs() < 1.0
            })
            .map(|inst| inst.radii)
            .collect();
        assert!(faces.len() > 1, "base and hover face: {faces:?}");
        assert!(
            faces.iter().all(|r| r.iter().all(|&r| r >= 14.0)),
            "{faces:?}"
        );
        rt.update(|s, _| s.update_notice = Some(UpdateNotice::Ready("0.6.9".into())));
        rt.frame(0.0);
        assert!(rt.find("release-notes").is_none());
        assert!(rt.find("desktop-update-action").is_some());
        rt.update(|s, _| s.update_notice = None);
        rt.frame(0.0);
        let (x, y) = rt.find("release-notes-close").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.state.release_notes.is_none());
        // Primary acknowledge button closes the popup card.
        rt.update(|s, _| s.release_notes = Some(("0.6.8".into(), vec![json!({"zh":"一"})])));
        rt.frame(0.0);
        let (x, y) = rt.find("release-notes-ack").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.state.release_notes.is_none());
        // Clicking the dimmed scrim outside the card dismisses it.
        rt.update(|s, _| s.release_notes = Some(("0.6.8".into(), vec![json!({"zh":"一"})])));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        rt.pointer_down(12.0, 12.0);
        rt.pointer_up(12.0, 12.0);
        rt.frame(0.0);
        assert!(rt.state.release_notes.is_none());
        rt.update(|s, _| s.release_notes = Some(("0.6.8".into(), vec![json!({"zh":"一"})])));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt.find("release-notes-history").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.state.release_notes.is_none());
        assert_eq!(rt.state.panel.as_deref(), Some("about"));
        assert!(
            rt.state
                .actions
                .iter()
                .any(|a| matches!(a, Action::ReadPanel(path) if path == "/settings")),
            "opening 更新历史 loads /settings"
        );
        rt.state.actions.clear();
        rt.update(|s, _| s.panel = None);
        rt.frame(0.0);
        rt.update(|s, _| s.release_notes = Some(("0.6.8".into(), vec![json!({"zh":"一"})])));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt.find("release-notes").unwrap();
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("release-notes").is_some());
        let (x, y) = rt.find("context-item-1").expect("关闭");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.state.release_notes.is_none());
        assert!(rt.state.panel.is_none());
        // Escape closes it as well.
        rt.update(|s, _| s.release_notes = Some(("0.6.8".into(), vec![json!({"zh":"一"})])));
        rt.frame(0.0);
        rt.key(rune::KeyEvent {
            key: rune::Key::Escape,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.state.release_notes.is_none());
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("release-notes").is_none());
        assert!(rt.state.actions.is_empty());
    }

    #[test]
    fn release_notes_popup_fits_desktop_and_narrow_windows_with_real_release_entries() {
        for width in [390.0, 1180.0] {
            let mut state = State::default();
            crate::fixtures::release_notes(&mut state);
            // The latest release may carry any subset of the four standard sections.
            let lines = &state.release_notes.as_ref().expect("a released version").1;
            let grouped = partition_release_entries(lines, genmubot_client_core::i18n::current());
            let (notices, features, improvements, fixes) = (
                !grouped.notices.is_empty(),
                !grouped.features.is_empty(),
                !grouped.improvements.is_empty(),
                !grouped.fixes.is_empty(),
            );
            assert!(notices || features || improvements || fixes);
            let rt = render(state, width);
            let elements = rt.elements();
            let card = elements
                .iter()
                .find(|e| e.key.as_deref() == Some("release-notes"))
                .expect("release-notes popup card");
            assert!(
                card.rect[0] >= 15.0 && card.rect[0] + card.rect[2] <= width - 15.0,
                "width={width}, rect={:?}",
                card.rect
            );
            assert!(
                card.rect[1] >= 30.0 && card.rect[1] + card.rect[3] <= 800.0 - 30.0,
                "width={width}, rect={:?}",
                card.rect
            );
            assert!(rt.find("release-notes-close").is_some());
            assert!(rt.find("release-notes-ack").is_some());
            assert!(rt.find("release-notes-history").is_some());
            assert_eq!(rt.find("release-notes-section-notices").is_some(), notices);
            assert_eq!(
                rt.find("release-notes-section-features").is_some(),
                features
            );
            assert_eq!(
                rt.find("release-notes-section-improvements").is_some(),
                improvements
            );
            assert_eq!(rt.find("release-notes-section-fixes").is_some(), fixes);
        }
    }

    #[test]
    fn release_notes_popup_orders_notices_features_improvements_and_fixes() {
        let mut state = window(None, 1180.0).state;
        state.release_notes = Some((
            "0.7.24".into(),
            vec![
                json!({"kind": "fix", "zh": "按钮显示：修复底栏按钮偶发消失", "en": "Bottom bar: fixed button disappearing"}),
                json!({"kind": "improvement", "zh": "滚动流畅度：优化长对话列表滑动响应", "en": "Scrolling: smoother long chat navigation"}),
                json!({"kind": "feature", "zh": "分块卡片：新增四分区正式更新说明弹窗", "en": "Sectioned card: added four-part release notes modal"}),
                json!({"kind": "notice", "zh": "备份提醒：请单独保管加密备份密码", "en": "Backup notice: store your encryption password separately"}),
                json!({"zh": "修复未标注分类的旧版条目", "en": "Fixed legacy untagged bug item"}),
            ],
        ));
        let rt = render(state, 1180.0);
        let elements = rt.elements();
        let rect_of = |key: &str| {
            elements
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing section {key}"))
                .rect
        };
        let notices = rect_of("release-notes-section-notices");
        let features = rect_of("release-notes-section-features");
        let improvements = rect_of("release-notes-section-improvements");
        let fixes = rect_of("release-notes-section-fixes");
        assert!(notices[1] + notices[3] <= features[1] + 0.5);
        assert!(features[1] + features[3] <= improvements[1] + 0.5);
        assert!(improvements[1] + improvements[3] <= fixes[1] + 0.5);

        // A release with only features omits the other three blocks cleanly.
        let mut features_only = window(None, 1180.0).state;
        features_only.release_notes = Some((
            "0.7.25".into(),
            vec![
                json!({"kind": "feature", "zh": "新增功能：仅包含功能更新", "en": "New feature: features only"}),
            ],
        ));
        let rt_only = render(features_only, 1180.0);
        assert!(rt_only.find("release-notes-section-notices").is_none());
        assert!(rt_only.find("release-notes-section-features").is_some());
        assert!(rt_only.find("release-notes-section-improvements").is_none());
        assert!(rt_only.find("release-notes-section-fixes").is_none());
    }

    #[test]
    fn pending_tasks_are_explicit_and_global_dialogs_keep_their_input_boundary() {
        let mut rt = window(Some(UpdateNotice::Ready("0.3.3".into())), 1180.0);
        rt.update(|s, _| {
            s.bots
                .push(json!({"id":"other","can_change_provider":false}))
        });
        rt.frame(0.0);
        assert!(rt.find("desktop-update-detail").is_some());
        rt.update(|s, _| s.panel = Some("settings".into()));
        rt.frame(0.0);
        assert!(rt.find("desktop-update-notice").is_none());
        assert!(rt.find("desktop-update-action").is_some());
        let elements = rt.elements();
        let action = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("desktop-update-action"))
            .unwrap();
        let modal = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("settings-modal"))
            .unwrap();
        assert!(action.rect[0] >= modal.rect[0] && action.rect[1] >= modal.rect[1]);
        assert!(action.rect[0] + action.rect[2] <= modal.rect[0] + modal.rect[2]);
        assert!(action.rect[1] + action.rect[3] <= modal.rect[1] + modal.rect[3]);
        assert_eq!(
            rt.state.update_notice,
            Some(UpdateNotice::Ready("0.3.3".into()))
        );
    }

    #[test]
    fn compact_release_history_resolves_active_language_without_pinning_all_locales() {
        let history = release_history();
        assert!(!history.is_empty());
        let first_item = &history[0].2[0];
        assert!(
            first_item.is_u64(),
            "release_history stores compact indices, not 15-language JSON objects"
        );
        let en = release_line_text(first_item, "en");
        let zh = release_line_text(first_item, "zh");
        let ja = release_line_text(first_item, "ja");
        assert!(!en.is_empty() && !zh.is_empty() && !ja.is_empty());
        assert_ne!(en, zh);
        // Inline object notes used by fixtures/tests still work directly.
        assert_eq!(
            release_line_text(&json!({"en": "Hello", "zh": "你好"}), "en"),
            "Hello"
        );
    }

    #[test]
    fn dismissed_update_persists_across_poll_and_startup_failure_cannot_be_dismissed() {
        let mut rt = window(Some(UpdateNotice::Ready("0.7.20".into())), 1180.0);
        assert!(rt.find("desktop-update-notice").is_some());
        assert!(rt.find("desktop-update-dismiss").is_some());

        // Dismissing keeps `update_notice` intact and records `dismissed_update`.
        let (x, y) = rt.find("desktop-update-dismiss").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(
            rt.state.dismissed_update,
            Some(UpdateNotice::Ready("0.7.20".into()))
        );
        assert!(rt.find("desktop-update-notice").is_none());
        assert!(rt.find("desktop-update-dismiss").is_none());

        // Desktop poll recomputing the same notice must not re-show it.
        let changed_same = std::rc::Rc::new(std::cell::Cell::new(true));
        let cs = changed_same.clone();
        rt.update(move |s, _| {
            cs.set(crate::desktop::sync_update_notice(
                s,
                Some(UpdateNotice::Ready("0.7.20".into())),
            ));
        });
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(!changed_same.get());
        assert!(rt.find("desktop-update-notice").is_none());

        // A newer distinct update notice clears dismissal and renders again.
        let changed_new = std::rc::Rc::new(std::cell::Cell::new(false));
        let cn = changed_new.clone();
        rt.update(move |s, _| {
            cn.set(crate::desktop::sync_update_notice(
                s,
                Some(UpdateNotice::Ready("0.7.21".into())),
            ));
        });
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(changed_new.get());
        assert!(rt.state.dismissed_update.is_none());
        assert!(rt.find("desktop-update-notice").is_some());
        assert!(rt.find("desktop-update-dismiss").is_some());

        // Mandatory startup failure must NEVER show dismiss (`×`) and must render cleanly.
        let mut startup_rt = Runtime::new(
            State {
                startup_update: true,
                update_notice: Some(UpdateNotice::Failed("network down".into())),
                dismissed_update: Some(UpdateNotice::Failed("network down".into())),
                ..State::default()
            },
            |s, _| startup(s, &crate::theme::kit(false), false, (900.0, 640.0)),
            (900.0, 640.0),
            Env::new(false, 1.0),
        );
        startup_rt.frame(0.0);
        assert!(startup_rt.find("desktop-update-content").is_some());
        assert!(startup_rt.find("desktop-update-dismiss").is_none());
    }

    #[test]
    fn release_notes_covers_content_and_respects_dismissed_update_notice() {
        let mut state = window(None, 1180.0).state;
        state.release_notes = Some(("0.7.20".into(), vec![json!({"zh":"新功能：弹窗居中显示"})]));
        let mut rt = render(state, 1180.0);

        // Shown modal covers native content (Mail WebViews).
        assert!(news_visible(&rt.state));
        assert!(super::super::island_dock::covers_content(&rt.state));
        assert!(rt.find("release-notes").is_some());

        // Active update notice hides release notes -> no longer covering content via release notes.
        rt.update(|s, _| s.update_notice = Some(UpdateNotice::Ready("0.7.21".into())));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(!news_visible(&rt.state));
        assert!(!super::super::island_dock::covers_content(&rt.state));
        assert!(rt.find("release-notes").is_none());
        assert!(rt.find("desktop-update-dismiss").is_some());

        let (x, y) = rt.find("desktop-update-dismiss").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(notice_dismissed(&rt.state));
        assert!(news_visible(&rt.state));
        assert!(super::super::island_dock::covers_content(&rt.state));
        assert!(rt.find("release-notes").is_some());

        // Dismissing release notes clears coverage.
        let (x, y) = rt.find("release-notes-ack").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(!news_visible(&rt.state));
        assert!(!super::super::island_dock::covers_content(&rt.state));
    }

    #[test]
    fn release_notes_long_content_clamps_scrolls_and_keeps_footer_clickable_on_short_windows() {
        let long_lines: Vec<serde_json::Value> = (1..=18)
            .map(|idx| {
                json!({
                    "zh": format!("条目 {idx}：这是一段较长的版本更新说明，用于在较矮窗口里验证居中弹窗高度上限与滚动区域行为。")
                })
            })
            .collect();

        // Short desktop window (600pt tall): card clamps with margin, scrolls, and ack stays clickable.
        let mut state = window(None, 900.0).state;
        state.release_notes = Some(("0.7.20".into(), long_lines.clone()));
        let mut rt = Runtime::new(
            state,
            crate::view::view,
            (900.0, 600.0),
            Env::new(false, 1.0),
        );
        rt.on_key = Some(crate::view::window_key);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        let card = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("release-notes"))
            .expect("release-notes card");
        assert!(
            card.rect[1] >= 31.0,
            "top margin preserved: {:?}",
            card.rect
        );
        assert!(
            card.rect[1] + card.rect[3] <= 600.0 - 31.0,
            "bottom margin preserved: {:?}",
            card.rect
        );
        assert!(rt.find("release-notes-scroll").is_some());
        let (ax, ay) = rt.find("release-notes-ack").expect("clickable ack button");
        assert!(
            ay >= card.rect[1] && ay <= card.rect[1] + card.rect[3],
            "ack button inside clamped card"
        );
        rt.pointer_down(ax, ay);
        rt.pointer_up(ax, ay);
        rt.frame(0.0);
        assert!(rt.state.release_notes.is_none());

        // Ultra-short viewport (180pt tall): card never overflows above top (top >= 0).
        let mut short_state = window(None, 360.0).state;
        short_state.release_notes = Some(("0.7.20".into(), long_lines));
        let mut short_rt = Runtime::new(
            short_state,
            crate::view::view,
            (360.0, 180.0),
            Env::new(false, 1.0),
        );
        short_rt.frame(0.0);
        short_rt.settle_all();
        short_rt.frame(0.0);
        let short_elements = short_rt.elements();
        let short_card = short_elements
            .iter()
            .find(|e| e.key.as_deref() == Some("release-notes"))
            .expect("ultra-short release-notes card");
        assert!(
            short_card.rect[1] >= 0.0 && short_card.rect[1] + short_card.rect[3] <= 180.5,
            "ultra-short card must never have negative top or overflow viewport: {:?}",
            short_card.rect
        );
    }

    #[test]
    fn release_notes_blocks_cmd_k_while_visible_and_releases_when_hidden_or_dismissed() {
        let mut state = window(None, 1180.0).state;
        state.release_notes = Some(("0.7.20".into(), vec![json!({"zh":"一"})]));
        let mut rt = render(state, 1180.0);

        // Cmd+K must be blocked while release-notes modal is on screen.
        rt.key(rune::KeyEvent {
            key: rune::Key::Command('k'),
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.state.panel.is_none());

        // When hidden behind an active update_notice, Cmd+K is NOT falsely blocked.
        rt.update(|s, _| s.update_notice = Some(UpdateNotice::Ready("0.7.21".into())));
        rt.frame(0.0);
        rt.key(rune::KeyEvent {
            key: rune::Key::Command('k'),
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(rt.state.panel.as_deref(), Some("search"));
    }

    #[test]
    fn escape_during_onboarding_or_fatal_preserves_unseen_release_notes() {
        let notes = Some(("0.7.20".into(), vec![json!({"zh":"一"})]));
        let mut onboarding_rt = render(
            State {
                fixture: true,
                ready: true,
                onboarding: crate::onboarding::Onboarding::desktop(),
                release_notes: notes.clone(),
                ..State::default()
            },
            1180.0,
        );
        assert!(!news_visible(&onboarding_rt.state));
        onboarding_rt.key(rune::KeyEvent {
            key: rune::Key::Escape,
            mods: rune::Mods::default(),
        });
        onboarding_rt.frame(0.0);
        assert_eq!(onboarding_rt.state.release_notes, notes);

        let mut fatal_rt = render(
            State {
                fixture: true,
                ready: true,
                fatal: Some("fatal error".into()),
                release_notes: notes.clone(),
                ..State::default()
            },
            1180.0,
        );
        assert!(!news_visible(&fatal_rt.state));
        fatal_rt.key(rune::KeyEvent {
            key: rune::Key::Escape,
            mods: rune::Mods::default(),
        });
        fatal_rt.frame(0.0);
        assert_eq!(fatal_rt.state.release_notes, notes);
    }

    #[test]
    fn release_notes_history_on_narrow_viewport_opens_about_history_list_and_loads_settings() {
        let mut state = window(None, 390.0).state;
        state.release_notes = Some(("0.7.20".into(), vec![json!({"zh":"一"})]));
        let mut rt = render(state, 390.0);
        let (x, y) = rt.find("release-notes-history").expect("更新历史 button");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.release_notes.is_none());
        assert_eq!(rt.state.panel.as_deref(), Some("about"));
        assert!(
            rt.state
                .actions
                .iter()
                .any(|a| matches!(a, Action::ReadPanel(path) if path == "/settings")),
            "narrow 更新历史 dispatches ReadPanel(/settings)"
        );
        assert!(
            rt.find("about-history-list").is_some(),
            "narrow viewport navigates directly to about-history-list rather than top-level settings nav"
        );
    }
}
