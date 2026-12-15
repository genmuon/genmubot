//! Effort is an optional override. A missing default is deliberately left unmarked.
use super::{
    State, Value, catalogue, effort_name, model_target, models, select_model, tr, write_model,
};
use crate::theme::{self, FocusHalo as _, font, radius};
use crate::view::{
    icons,
    parts::{LevelTrack, Slider},
};
use rune::{El, col, el, icon, row, text};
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
    let pending = s.model_menu.effort_pending.as_ref().filter(|_| {
        s.panel.as_deref() == Some("composer-model")
            && s.model_menu.target.as_deref() == bot["id"].as_str()
    });
    let explicit = pending.map_or_else(
        || {
            bot["effort"]
                .as_str()
                .or_else(|| current["legacy_effort"].as_str())
        },
        |level| level.as_deref(),
    );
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
        format!("{} · {caption}", tr("默认"))
    } else {
        caption.clone()
    };
    let id = bot["id"].as_str()?.to_owned();
    let thread = s.thread.clone();
    let route =
        |bot: &Value| ["computer", "provider", "vendor", "model"].map(|key| bot[key].clone());
    let original = route(bot);
    let commit = move |s: &mut State, level: Option<&str>| {
        s.model_menu.effort_preview = None;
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
        if before == level {
            return;
        }
        let Ok(patch) = models::effort(&bot, &groups, level) else {
            return;
        };
        if bot["team"].is_object() {
            select_model(
                s,
                &id,
                &patch,
                Some(&format!("{} · {}", tr("思考强度"), effort_name(level))),
            );
        } else {
            write_model(s, &id, &patch);
        }
    };
    // Reserve the widest stop so the reset action never shifts during a drag.
    let title = tr("思考强度");
    let default_text = tr("默认");
    let heading_font = font(k, 13.0, 600.0);
    let reset_font = font(k, 12.0, 500.0);
    let width = |s: &str| rune::text::measure(s, &[], heading_font, None).0.ceil();
    let widest = levels
        .iter()
        .map(|v| width(&effort_name(v.as_str())))
        .fold(0.0, f32::max);
    let room = WIDTH - width(&title) - widest - 2.0 * 8.0; // heading gaps
    let text_button = rune::text::measure(&default_text, &[], reset_font, None)
        .0
        .ceil()
        + 16.0;
    let show_text = text_button <= room.min(140.0);
    let show_icon = !show_text || text_button + 13.0 + 4.0 <= room.min(140.0);
    let auto = explicit.is_none();
    let reset = commit.clone();
    let reset_button = row()
        .key("model-effort-default")
        .role("button")
        .label(tr("恢复默认"))
        .checked(auto)
        .h(28.0)
        .px(8.0)
        .gap(4.0)
        .center_y()
        .max_w(140.0)
        .radius(radius::PILL)
        .fill(if auto {
            theme::chosen_fill(k)
        } else {
            theme::well_fill(k)
        })
        .hover(theme::hover_fill(k))
        .focus_halo(k, radius::PILL)
        .children(show_icon.then(|| {
            icon(if auto { &icons::CHECK } else { &icons::REFRESH }, 13.0).color(if auto {
                k.c.icon_accent
            } else {
                k.c.text_muted
            })
        }))
        .children(show_text.then(|| {
            text(default_text)
                .font(reset_font)
                .truncate()
                .min_w(0.0)
                .shrink()
                .color(if auto { k.c.text_accent } else { k.c.text_base })
        }))
        .focusable(!auto && !blocked)
        .disabled(auto || blocked)
        .on_press(move |s: &mut State| reset(s, None));
    let heading = row()
        .h(28.0)
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text(title)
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
        )
        .children((!auto || default.is_some()).then_some(reset_button));
    let names: Vec<_> = levels
        .iter()
        .filter_map(|level| level.as_str().map(str::to_owned))
        .collect();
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
        move |s, v| {
            if let Some(level) = names.get(v.round() as usize) {
                commit(s, Some(level));
            }
        },
    );
    let block = col()
        .key("model-effort-section")
        .w_full()
        .gap(6.0)
        .child(el().w_full().h(1.0).fill(theme::separator(k)))
        .child(col().w(WIDTH).mx(8.0).gap(2.0).child(heading).child(slider));
    Some((block, 61.0))
}
