//! Full model-choice payloads.
use super::*;
use genmubot_client_core::i18n::t;
use rune::ScrollSpec;
use std::{borrow::Cow, collections::HashSet, rc::Rc};

fn list(value: &Value, key: &str) -> Vec<String> {
    value[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}
fn payload(value: &Value, custom_vendor: bool) -> Value {
    // Other preference edits preserve model IDs saved by older clients.
    let mut body = json!({"preferred":value["preferred"],"hidden":list(value,"hidden"),"added":list(value,"added")});
    if custom_vendor {
        body["efforts"] = json!(list(value, "efforts"));
        body["fast"] = json!(value["fast"] == true);
    }
    if let Some(revision) = value.get("team_revision") {
        body["team_revision"] = revision.clone();
    }
    body
}

fn is_custom_vendor_row(data: &Value, id: &str) -> bool {
    !matches!(id, "ollama" | "lmstudio" | "opencode-console")
        && !data["presets"].as_array().is_some_and(|presets| {
            presets
                .iter()
                .any(|preset| preset["id"].as_str() == Some(id))
        })
}
pub(super) fn listed_models(value: &Value) -> impl Iterator<Item = &Value> {
    value["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|model| {
            model["listed"] != false && model["id"].as_str().is_some_and(|id| !id.is_empty())
        })
}
fn rows(value: &Value) -> impl Iterator<Item = (&str, Cow<'_, str>)> {
    // Assign labels before filtering so switches and preferred models use the same names.
    let mut names = HashSet::new();
    listed_models(value).filter_map(move |model| {
        let id = model["id"].as_str()?;
        let name = model["name"]
            .as_str()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or(id);
        let label = if names.insert(name) {
            Cow::Borrowed(name)
        } else {
            Cow::Owned(format!("{name}\u{2003}{id}"))
        };
        Some((id, label))
    })
}

fn effort_label(effort: &str) -> String {
    super::super::extras::effort_name(Some(effort))
}

/// Matches a legacy Antigravity `<base>-<effort>` preference against a listed grouped base model.
fn grouped_antigravity_preferred<'a>(
    provider: &'a Value,
    pref: &'a str,
) -> Option<(&'a Value, &'a str, &'a str)> {
    if provider["id"] != "antigravity" || pref.is_empty() {
        return None;
    }
    if listed_models(provider).any(|model| model["id"].as_str() == Some(pref)) {
        return None;
    }
    listed_models(provider).find_map(|model| {
        let (base, effort) =
            crate::composition::models::match_grouped_antigravity_row(model, pref)?;
        Some((model, base, effort))
    })
}

fn matches_model_id(p: &Value, a: &str, b: &str) -> bool {
    crate::composition::models::matches_model_id(
        crate::composition::models::is_gemini_source(p),
        a,
        b,
    )
}

/// Reuse the same ID rules for the count, preferred model, switches and bulk actions.
fn model_key(p: &Value) -> fn(&str) -> &str {
    if crate::composition::models::is_gemini_source(p) {
        crate::composition::models::normalize_gemini_model
    } else {
        |id| id
    }
}

fn hidden_models(p: &Value) -> impl Fn(&str) -> bool + '_ {
    let key = model_key(p);
    let hidden: HashSet<_> = p["hidden"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(key)
        .collect();
    move |id| hidden.contains(key(id))
}

/// How many models are shown, when some are not. Counts only discoverable models: hidden IDs may
/// also include historical entries.
pub(super) fn summary(s: &State, p: &Value) -> Option<String> {
    let hidden = hidden_models(p);
    let mut total = 0;
    let mut visible = 0;
    for model in listed_models(p) {
        total += 1;
        if !hidden(model["id"].as_str().unwrap_or_default()) {
            visible += 1;
        }
    }
    (visible < total || total == 0).then(|| {
        t(
            if shared_vendor(s, p) {
                "已开放 {0} / {1}"
            } else {
                "已显示 {0} / {1}"
            },
            &[&visible.to_string(), &total.to_string()],
        )
    })
}

fn set_hidden(provider: &Value, body: &mut Value, hidden: Vec<String>) {
    let is_hidden = |model: &str| {
        hidden
            .iter()
            .any(|entry| matches_model_id(provider, entry, model))
    };
    if body["preferred"].as_str().is_some_and(|pref| {
        is_hidden(pref)
            || grouped_antigravity_preferred(provider, pref)
                .is_some_and(|(_, base, _)| is_hidden(base))
    }) {
        body["preferred"] = Value::Null;
    }
    body["hidden"] = json!(hidden);
}
// Capture one catalogue snapshot for the visible rows. Build the edit only on a click.
fn visibility_action(
    provider: Rc<Value>,
    custom: bool,
    ids: Vec<String>,
    hide: bool,
) -> impl Fn(&mut State) {
    move |s| {
        let key = model_key(&provider);
        let mut body = payload(&provider, custom);
        let mut hidden = list(&body, "hidden");
        if hide {
            let mut seen = HashSet::new();
            hidden.extend(ids.iter().filter(|id| seen.insert(key(id))).cloned());
        } else {
            let show: HashSet<_> = ids.iter().map(|id| key(id)).collect();
            hidden.retain(|id| !show.contains(key(id)));
        }
        set_hidden(&provider, &mut body, hidden);
        request(s, provider["id"].as_str().unwrap_or(""), "choices", body);
    }
}

fn pref_key(id: &str) -> String {
    format!("provider-preferred-{id}")
}

/// The models Preferred models offers: those shown, a legacy Antigravity `<base>-<effort>` choice
/// beside its base. Nothing for "none": a stored null shows what runs then (`unset`).
fn preferred_options(p: &Value) -> Vec<(String, String)> {
    let hidden = hidden_models(p);
    let pref = p["preferred"].as_str().unwrap_or("");
    let grouped = grouped_antigravity_preferred(p, pref).filter(|(_, base, _)| !hidden(base));
    let mut options: Vec<(String, String)> = Vec::new();
    for (mid, label) in rows(p).filter(|(id, _)| !hidden(id)) {
        let is_grouped_base = grouped.is_some_and(|(_, base, _)| base == mid);
        options.push((mid.to_owned(), label.to_string()));
        if is_grouped_base && let Some((_, _, effort)) = grouped {
            let saved = format!("{label}\u{2003}{}", effort_label(effort));
            let saved = if options.iter().any(|(_, existing)| existing == &saved) {
                format!("{saved}\u{2003}{pref}")
            } else {
                saved
            };
            options.push((pref.to_owned(), saved));
        }
    }
    options
}

/// Which option a provider with no (or no longer shown) preferred model runs: the model its CLI
/// names as its own default (the id-less row's description), else the first one shown.
fn unset(p: &Value, options: &[(String, String)]) -> usize {
    let named = p["models"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|model| model["id"].is_null())
        .and_then(|model| model["description"].as_str())
        .filter(|name| !name.is_empty());
    named
        .and_then(|name| {
            options
                .iter()
                .position(|(id, label)| label == name || id == name)
        })
        .unwrap_or(0)
}

/// Preferred models: the trigger in the card, or with `layer` its open list there, on the menu
/// glass every other select opens on, so the rows under it never show through.
fn preferred(
    s: &State,
    k: &Kit,
    p: &Value,
    vendor: bool,
    layer: Option<&mut Vec<El>>,
) -> Option<El> {
    let id = p["id"].as_str().unwrap_or("");
    let key = pref_key(id);
    let options = preferred_options(p);
    if options.is_empty() {
        return None;
    }
    let shared = shared_vendor(s, p);
    let label = tr(if shared {
        "团队默认"
    } else {
        "首选模型"
    });
    // A shared vendor that is not the team's default must not show a tick on its
    // first model. The next explicit selection moves the whole team's default.
    let pref = if shared {
        let active = &s.providers_data()["default_model"];
        (active["vendor"] == id)
            .then(|| active["model"].as_str())
            .flatten()
    } else {
        p["preferred"].as_str()
    };
    let at = pref
        .and_then(|pref| {
            options
                .iter()
                .position(|(model, _)| matches_model_id(p, model, pref))
        })
        .or_else(|| (!shared).then(|| unset(p, &options)));
    if let Some(layer) = layer {
        let labels = options
            .iter()
            .map(|(_, label)| label.clone())
            .collect::<Vec<_>>();
        let pid = id.to_owned();
        let body = payload(p, vendor);
        layer.extend(crate::view::select_menu(
            s,
            k,
            &key,
            &label,
            &labels,
            at,
            240.0,
            move |s: &mut State, chosen, _| {
                let mut body = body.clone();
                body["preferred"] = json!(options[chosen].0);
                request(s, &pid, "choices", body);
            },
        ));
        return None;
    }
    let toggle = key.clone();
    let current = at
        .map(|at| options[at].1.clone())
        .unwrap_or_else(|| tr("设为团队默认"));
    Some(
        crate::view::select_field(
            k,
            &format!("{key}-trigger"),
            &label,
            &current,
            crate::view::select_open(s, &key),
            locked(s),
            move |s: &mut State| crate::view::toggle_select(s, &toggle),
        )
        .min_w(0.0)
        .shrink(),
    )
}

pub(super) fn overlays(s: &State, k: &Kit) -> Vec<El> {
    let mut layer = Vec::new();
    let data = s.providers_data();
    for (key, vendor) in [("providers", false), ("vendors", true)] {
        for provider in data[key].as_array().into_iter().flatten() {
            let id = provider["id"].as_str().unwrap_or("");
            if crate::view::select_open(s, &pref_key(id)) && !locked(s) {
                let custom = vendor && is_custom_vendor_row(data, id);
                let _ = preferred(s, k, provider, custom, Some(&mut layer));
            }
        }
    }
    layer
}

/// More models than the list shows at once stand two to a row where the card has the width.
const PAIRED: usize = 8;
/// The narrowest a column of the list gets, its name and switch: under two of these the list
/// is one column.
const MODEL_COLUMN: f32 = 200.0;
/// How many columns the list's last layout had room for ("1" or "2"); `wide` until it is laid out.
const ACROSS: &str = "providers-model-columns";

/// A setting's row in the card: its name, then its control at the right.
fn setting(k: &Kit, name: &str, control: El) -> El {
    row()
        .w_full()
        .min_h(44.0)
        .px(16.0)
        .py(6.0)
        .gaps(6.0, 12.0)
        .center_y()
        .flex_wrap()
        .child(named(k, name).grow(1.0))
        .child(control)
}

/// A row's name, shrinking and wrapping cleanly on verbose locales or narrow cards.
fn named(k: &Kit, name: &str) -> El {
    let name = tr(name);
    let style = crate::theme::font(k, 13.0, 500.0);
    text(name)
        .font(style)
        .color(k.c.text_base)
        .min_w(0.0)
        .wrap_anywhere()
}

/// A provider's model card: preferred models, the list, and on custom
/// API relays manual effort-level chips plus fast mode where supported. Official presets
/// determine effort levels automatically per model without cluttering the detail card.
pub(super) fn model_section(
    s: &State,
    k: &Kit,
    p: &Value,
    vendor: bool,
    custom_vendor: bool,
    wide: bool,
    refresh: Option<El>,
) -> Option<El> {
    let id = p["id"].as_str().unwrap_or("");
    let total = listed_models(p).count();
    let filter = format!("provider-filter-{id}");
    let needle = current(s, &filter, "").trim().to_lowercase();
    let mut content = Vec::new();
    let paired = s.edits.get(ACROSS).map_or(wide, |edit| edit.text == "2");
    if let Some(control) = preferred(s, k, p, custom_vendor, None) {
        let title = if shared_vendor(s, p) {
            "团队默认"
        } else {
            "首选模型"
        };
        content.push(if paired {
            setting(
                k,
                title,
                control
                    .w_full()
                    .max_w(240.0)
                    .min_w(0.0)
                    .grow(1.0)
                    .flex_basis(180.0),
            )
        } else {
            col()
                .w_full()
                .px(16.0)
                .py(10.0)
                .gap(6.0)
                .child(named(k, title))
                .child(control)
        });
    }
    if total > 0 {
        let record = Rc::new(p.clone());
        let hidden = hidden_models(p);
        let shown = rows(p)
            .filter(|(id, name)| {
                needle.is_empty() || format!("{name} {id}").to_lowercase().contains(&needle)
            })
            .map(|(id, name)| (id.to_owned(), name.into_owned(), hidden(id)))
            .collect::<Vec<_>>();
        let scroll = format!("provider-model-scroll-{id}");
        let search = total > PAIRED || !needle.is_empty();
        let mut heading = row()
            .w_full()
            .min_h(24.0)
            .px(6.0)
            .gap(8.0)
            .flex_wrap()
            .justify_end()
            .center_y();
        if search {
            let escape = filter.clone();
            let clear = filter.clone();
            let on_clear = scroll.clone();
            let reset = scroll.clone();
            let on_escape = scroll.clone();
            let well = crate::view::panels::search_well_with(
                s,
                k,
                &filter,
                "搜索模型",
                Vec::new(),
                |input| {
                    let input = input
                        // A new query starts at its first match, even when the previous
                        // result still exists far down the unfiltered virtual list.
                        .on_change(move |_: &mut State, tx| tx.scroll_to_y(&reset, 0.0))
                        .on_key(move |s: &mut State, event, tx| {
                            let cleared = crate::theme::escape_clears(s.edit_mut(&escape), event);
                            if cleared {
                                tx.scroll_to_y(&on_escape, 0.0);
                            }
                            cleared
                        })
                        // Enter in the filter must never press the form's default button.
                        .on_submit(|_: &mut State, _| {})
                        .clear_button()
                        .clear_button_label(tr("清空搜索"))
                        .on_action(move |s: &mut State, tx| {
                            *s.edit_mut(&clear) = TextEdit::new("");
                            tx.focus_in(format!("field-{clear}"), "input", false);
                            tx.scroll_to_y(&on_clear, 0.0);
                        });
                    if needle.is_empty() {
                        input
                    } else {
                        input.trailing(
                            text(t("匹配 {0} 项", &[&shown.len().to_string()]))
                                .key(format!("provider-matches-{id}"))
                                .font(crate::theme::tnum(crate::theme::font(k, 12.0, 500.0)))
                                .color(k.c.text_muted),
                        )
                    }
                },
            );
            heading = heading.child(if paired {
                // Keep the query visible beside the count. Longer actions wrap below.
                well.min_w(288.0).flex_basis(288.0).grow(1.0)
            } else {
                well.w_full()
            });
        }
        let mut buttons = Vec::new();
        for hide in [false, true] {
            let ids = shown
                .iter()
                .filter(|(_, _, off)| *off != hide)
                .map(|(id, _, _)| id.clone())
                .collect::<Vec<_>>();
            if ids.is_empty() {
                continue;
            }
            let title = match (shared_vendor(s, p), needle.is_empty(), hide) {
                (true, _, false) => "开放 {0} 项",
                (true, _, true) => "收回 {0} 项",
                (false, true, false) => "全部显示",
                (false, true, true) => "全部隐藏",
                (false, false, false) => "显示 {0} 项",
                (false, false, true) => "隐藏 {0} 项",
            };
            let title = t(title, &[&ids.len().to_string()]);
            let key = format!(
                "provider-{id}-{}",
                if hide { "hide-all" } else { "show-all" }
            );
            let button = crate::theme::Button::new(title)
                .variant(ButtonVariant::Ghost)
                .disabled(locked(s))
                .on_press(visibility_action(record.clone(), custom_vendor, ids, hide));
            let button = if paired && search {
                button.control_size(ControlSize::Small)
            } else {
                button.compact()
            };
            buttons.push(button.build(k).key(key));
        }
        if !buttons.is_empty() {
            heading = heading.child(
                row()
                    .gap(8.0)
                    .center_y()
                    .justify_end()
                    .flex_wrap()
                    .min_w(0.0)
                    .shrink()
                    .children(buttons),
            );
        }
        // Its width says whether two columns fit; a scroll that only moves it runs no view.
        let mut section = col()
            .w_full()
            .min_w(0.0)
            .px(10.0)
            .py(10.0)
            .gap(8.0)
            .child(heading)
            .on_layout_tx(|s: &mut State, [_, _, width, _], tx| {
                let fits = if width - 20.0 >= 2.0 * MODEL_COLUMN + 16.0 {
                    "2"
                } else {
                    "1"
                };
                if s.edits.get(ACROSS).is_some_and(|edit| edit.text == fits) {
                    tx.live_only();
                } else {
                    s.edits.insert(ACROSS.into(), TextEdit::new(fits));
                }
            });
        if !shown.is_empty() {
            let kit = k.clone();
            let across = if paired && total > PAIRED { 2 } else { 1 };
            let keys: Vec<String> = shown.iter().step_by(across).map(|m| m.0.clone()).collect();
            section = section.child(crate::view::parts::dialog_scroll(
                k,
                col()
                    .key(scroll)
                    .w_full()
                    .max_h(260.0)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .child(crate::view::virtual_column().w_full().virtual_rows(
                        shown.len().div_ceil(across),
                        36.0,
                        move |_, i| Cow::Owned(format!("provider-model-{}", keys[i])),
                        move |s: &State, i| {
                            let models = &shown[i * across..];
                            let line =
                                if across == 1 {
                                    row().w_full().child(model_row(
                                        s,
                                        &kit,
                                        &record,
                                        custom_vendor,
                                        &models[0],
                                    ))
                                } else {
                                    // The second column keeps its place under an odd count's last.
                                    row().w_full().gap(16.0).children((0..across).map(|at| {
                                        // Both start from nothing, so they share the row evenly.
                                        col().w(0.0).grow(1.0).min_w(0.0).children(
                                            models.get(at).map(|model| {
                                                model_row(s, &kit, &record, custom_vendor, model)
                                            }),
                                        )
                                    }))
                                };
                            line.child(
                                crate::theme::hairline(&kit)
                                    .pin(Some(0.0), Some(0.0), Some(0.0), None)
                                    .a11y_hidden(),
                            )
                        },
                    )),
            ));
        } else {
            section = section.child(crate::view::empty_note(k, "没有找到匹配的模型"));
        }
        content.push(section);
    }
    if vendor {
        if custom_vendor {
            let expand_key = format!("vendor-efforts-open-{id}");
            let efforts = list(p, "efforts");
            let levels = if p["engine"] == "codex" {
                &ALL_EFFORTS[..]
            } else {
                &ALL_EFFORTS[2..]
            };
            let open = s.edits.contains_key(&expand_key);
            let summary = if efforts.is_empty() {
                tr("已关闭")
            } else {
                levels
                    .iter()
                    .copied()
                    .filter(|lvl| efforts.iter().any(|e| e == lvl))
                    .map(effort_label)
                    .collect::<Vec<_>>()
                    .join("\u{2003}")
            };
            let toggle_key = expand_key.clone();
            let header = row()
                .key(format!("vendor-efforts-toggle-{id}"))
                .role("button")
                .label(tr("思考强度"))
                .expanded(open)
                .focusable(!locked(s))
                .disabled(locked(s))
                .w_full()
                .min_h(44.0)
                .px(16.0)
                .py(6.0)
                .gap(10.0)
                .center_y()
                .hover(crate::theme::hover_fill(k))
                .on_press(move |s: &mut State| {
                    if !locked(s) && s.edits.remove(&toggle_key).is_none() {
                        s.edits.insert(toggle_key.clone(), TextEdit::new("on"));
                    }
                })
                .child(named(k, "思考强度").grow(1.0))
                .child(
                    text(summary)
                        .font(crate::theme::font(k, 12.0, 400.0))
                        .color(k.c.text_muted)
                        .max_lines(1)
                        .truncate()
                        .shrink(),
                )
                .child(crate::view::menu_chevron(open, 14.0).color(k.c.icon_base));
            let header = crate::theme::focus_ring(k, header, crate::theme::radius::MD);
            let mut section = col().w_full().child(header);
            if open {
                let mut chips = row()
                    .w_full()
                    .px(16.0)
                    .pb(12.0)
                    .pt(2.0)
                    .gap(8.0)
                    .flex_wrap()
                    .center_y();
                for &level in levels {
                    let mut body = payload(p, true);
                    let mut next = efforts.clone();
                    let checked = next.iter().any(|v| v == level);
                    let pid = id.to_owned();
                    if checked {
                        next.retain(|v| v != level);
                    } else {
                        next.push(level.to_owned());
                    }
                    body["efforts"] = json!(
                        levels
                            .iter()
                            .copied()
                            .filter(|v| next.iter().any(|e| e == v))
                            .collect::<Vec<_>>()
                    );
                    let text_label = effort_label(level);
                    chips = chips.child(
                        crate::view::checkbox::Checkbox::new(checked)
                            .label(text_label)
                            .disabled(locked(s))
                            .on_toggle(move |s: &mut State| {
                                if !locked(s) {
                                    request(s, &pid, "choices", body.clone());
                                }
                            })
                            .build(k)
                            .key(format!("vendor-effort-{id}-{level}")),
                    );
                }
                section = section.child(chips);
            }
            content.push(section);
        }
        // Not where the switch would do nothing (official presets auto-detect per model).
        if custom_vendor && p["can_fast"] != false {
            let mut body = payload(p, true);
            body["fast"] = json!(p["fast"] != true);
            let pid = id.to_owned();
            content.push(
                crate::view::list_row::switch_row(
                    k,
                    format!("vendor-fast-{id}"),
                    tr("快速模式"),
                    p["fast"] == true,
                    locked(s),
                    move |s: &mut State| request(s, &pid, "choices", body.clone()),
                )
                .px(16.0),
            );
        }
    }
    if content.is_empty() {
        return None;
    }
    let count = summary(s, p).map(|label| {
        text(label)
            .key(format!("provider-count-{id}"))
            .font(crate::theme::tnum(crate::theme::font(k, 12.0, 500.0)))
            .color(k.c.text_muted)
    });
    let actions = match refresh {
        Some(refresh) => Some(
            row()
                .gap(8.0)
                .center_y()
                .flex_wrap()
                .justify_end()
                .children(count)
                .child(refresh),
        ),
        None => count,
    };
    Some(section(k, "模型", actions, content))
}

const ALL_EFFORTS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

fn model_row(
    s: &State,
    k: &Kit,
    p: &Rc<Value>,
    vendor: bool,
    model: &(String, String, bool),
) -> El {
    let (mid, name, hidden) = model;
    let id = p["id"].as_str().unwrap_or("");
    let on = !hidden;
    let disabled = locked(s);
    let line = row()
        .key(format!("provider-visible-{id}-{mid}"))
        .role("switch")
        .label(name.clone())
        .checked(on)
        .focusable(!disabled)
        .disabled(disabled)
        .w_full()
        .min_h(36.0)
        .px(6.0)
        .gap(8.0)
        .center_y()
        .radius(crate::theme::radius::MD)
        // A row is one line tall: a long name is cut, not run into the next.
        .child(
            label(name, k)
                .max_lines(1)
                .grow(1.0)
                .min_w(0.0)
                .a11y_hidden(),
        )
        .child(crate::theme::switch_track(on, disabled, k));
    if disabled {
        return line.opacity(0.5);
    }
    crate::view::list_row::states(k, line, false).on_press(visibility_action(
        p.clone(),
        vendor,
        vec![mid.clone()],
        on,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_google_prefixed_hidden_and_preferred_normalize_against_gemini_models() {
        let google = json!({
            "id": "google",
            "name": "Google",
            "engine": "gemini",
            "preferred": "google/gemini-2.5-pro",
            "hidden": ["google/gemini-2.5-flash"],
            "added": [],
            "models": [
                {"id": "gemini-2.5-pro", "name": "Gemini 2.5 Pro", "listed": true},
                {"id": "gemini-2.5-flash", "name": "Gemini 2.5 Flash", "listed": true}
            ]
        });
        let options = preferred_options(&google);
        assert_eq!(
            options,
            vec![("gemini-2.5-pro".to_owned(), "Gemini 2.5 Pro".to_owned())]
        );
        assert!(matches_model_id(
            &google,
            &options[0].0,
            "google/gemini-2.5-pro"
        ));
        let mut body = payload(&google, true);
        set_hidden(&google, &mut body, vec!["gemini-2.5-pro".into()]);
        assert_eq!(body["preferred"], Value::Null);
    }
}
