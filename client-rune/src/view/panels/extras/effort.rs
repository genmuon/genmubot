//! Effort is an optional override. A missing default is deliberately left unmarked.
use super::{
    State, Value, catalogue, effort_name, model_target, models, select_model, tr, write_model,
};
use crate::theme::{self, font};
use crate::view::parts::{LevelTrack, Slider};
use rune::{El, col, el, row, text};
use rune_kit::Kit;

const WIDTH: f32 = 272.0;
const INSET: f32 = 12.0;

/// The header and the composer chip both reflect the latest released
/// setting until its save finishes. A drag preview belongs to the header only.
pub(super) fn selection<'a>(
    s: &'a State,
    bot: &'a Value,
    current: &'a Value,
) -> (Option<&'a str>, Option<&'a str>) {
    let pending = s.model_menu.effort_pending.as_deref().filter(|_| {
        s.panel.as_deref() == Some("composer-model")
            && s.model_menu.target.as_deref() == bot["id"].as_str()
    });
    let explicit = pending
        .or_else(|| bot["effort"].as_str())
        .or_else(|| current["legacy_effort"].as_str());
    let default = current["default_effort"]
        .as_str()
        .filter(|_| current["legacy_effort"].is_null());
    (
        explicit.filter(|level| models::supports(current, level)),
        default,
    )
}

pub(super) fn control(
    s: &State,
    k: &Kit,
    bot: &Value,
    current: &Value,
    blocked: bool,
) -> Option<(El, f32)> {
    let levels = current["efforts"].as_array()?;
    if levels.len() < 2 {
        return None;
    }
    let max = (levels.len() - 1) as f32;
    let (explicit, default) = selection(s, bot, current);
    let saved = explicit
        .or(default)
        .and_then(|value| levels.iter().position(|level| level == value));
    let preview = s.model_menu.effort_preview.map(|pos| pos.clamp(0.0, max));
    let at = preview.map(|v| v.round() as usize).or(saved);
    let value = at.and_then(|i| levels[i].as_str());
    let caption = effort_name(value);
    let accessible = if preview.is_none() && explicit.is_none() && value.is_some() {
        format!("{}, {caption}", tr("默认"))
    } else {
        caption.clone()
    };
    let id = bot["id"].as_str()?.to_owned();
    let thread = s.thread.clone();
    let route =
        |bot: &Value| ["computer", "provider", "vendor", "model"].map(|key| bot[key].clone());
    let original = route(bot);
    let names: Vec<_> = levels
        .iter()
        .filter_map(|level| level.as_str().map(str::to_owned))
        .collect();
    let commit = move |s: &mut State, v: f32| {
        s.model_menu.effort_preview = None;
        let Some(level) = names.get(v.round() as usize).map(String::as_str) else {
            return;
        };
        if blocked
            || s.panel.as_deref() != Some("composer-model")
            || s.model_menu.target.as_deref() != Some(&id)
            || s.thread != thread
            || s.model_change_status(&id).is_some()
            || s.computer_move_pending(&id)
            || s.stale_chat_models(&id)
        {
            return;
        }
        let Some(bot) = model_target(s, Some(&id)).filter(|bot| route(bot) == original) else {
            return;
        };
        let groups = catalogue(s, &bot, s.catalogue(Some(&id)));
        let current = models::current(&bot, &groups);
        let (before, _) = selection(s, &bot, &current);
        if before == Some(level) {
            return;
        }
        let Ok(patch) = models::effort(&bot, &groups, Some(level)) else {
            return;
        };
        if bot["team"].is_object() {
            select_model(
                s,
                &id,
                &patch,
                Some(&format!(
                    "{}\u{2003}{}",
                    tr("思考强度"),
                    effort_name(Some(level))
                )),
            );
        } else {
            write_model(s, &id, &patch);
        }
    };
    let heading_font = font(k, 13.0, 600.0);
    let heading = row()
        .h(28.0)
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text(tr("思考强度"))
                .key("model-effort-title")
                .role("heading")
                .font(heading_font)
                .truncate()
                .min_w(0.0)
                .shrink()
                .color(k.c.text_base),
        )
        .child(
            text(caption)
                .key("model-effort-value")
                .font(heading_font)
                .color(k.c.text_accent)
                .truncate()
                .min_w(0.0)
                .grow(1.0),
        );
    let slider = Slider {
        key: "model-effort".into(),
        label: tr("思考强度"),
        value: at.unwrap_or(0) as f32,
        min: 0.0,
        max,
        step: 1.0,
        width: WIDTH,
        value_text: accessible,
        ticks: Some(1.0),
        disabled: blocked,
    }
    .track(
        k,
        Some(LevelTrack {
            inset: INSET,
            position: preview.or_else(|| saved.map(|i| i as f32)),
            dragging: preview.is_some(),
            cancel: |s| s.model_menu.effort_preview = None,
        }),
        |s, v| s.model_menu.effort_preview = Some(v),
        commit,
    );
    let block = col()
        .key("model-effort-section")
        .w_full()
        .gap(6.0)
        .child(el().w_full().h(1.0).fill(theme::separator(k)))
        .child(col().w(WIDTH).mx(8.0).gap(2.0).child(heading).child(slider));
    Some((block, 61.0))
}
