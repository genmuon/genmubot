//! The workbench's collaboration creation and member editor.
use super::*;
use rune_kit::{ButtonVariant, TextInput};

const FEWEST: usize = 2;
const MOST: usize = 6;

pub(super) use crate::model::COMMANDER;
#[derive(Default)]
pub(crate) struct RoomDraft {
    id: Option<String>,
    original_name: String,
    original_members: Vec<String>,
    needs_lead: bool,
    name: rune::TextEdit,
    members: Vec<String>,
    previous_members: Option<Vec<String>>,
    adding: bool,
    choosing_lead: bool,
    missing_members: bool,
}

impl RoomDraft {
    pub(crate) fn is_new(&self) -> bool {
        self.id.is_none()
    }

    pub(crate) fn has_active_preedit(&self) -> bool {
        self.name.preedit().is_some()
    }
}

fn eligible(bot: &Value, existing: bool) -> bool {
    // The coordinator can schedule only local workbench members. A shared
    // company Bot lives on a different workbench even when listed here.
    !bot["team"].is_object()
        && (existing
            || (bot["id"].is_string()
                && !bot["members"].is_array()
                && bot["hidden"] != true
                && bot["deleted"] != true
                && bot["special"].is_null()))
}

pub(super) fn can_create(s: &State) -> bool {
    s.bots
        .iter()
        .filter(|bot| eligible(bot, false))
        .take(FEWEST)
        .count()
        == FEWEST
}

pub(super) fn open(s: &mut State, id: Option<&str>) {
    let mut room = RoomDraft::default();
    if let Some(id) = id {
        let Some(bot) = s.bots.iter().find(|bot| bot["id"] == id) else {
            return;
        };
        let Some(members) = bot["members"].as_array() else {
            return;
        };
        room.id = Some(id.to_owned());
        room.original_name = bot["name"].as_str().unwrap_or_default().to_owned();
        room.original_members = members
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        room.name = rune::TextEdit::new(&room.original_name);
        room.members = room
            .original_members
            .iter()
            .filter(|id| s.bots.iter().any(|b| b["id"] == **id))
            .cloned()
            .collect();
        room.needs_lead = bot["room_mode"] != COMMANDER;
        room.choosing_lead = room.needs_lead
            && room.members.len() >= FEWEST
            && room
                .members
                .iter()
                .all(|id| s.bots.iter().any(|b| b["id"] == *id && eligible(b, true)));
        if room.choosing_lead {
            room.previous_members = Some(room.members.clone());
        }
    }
    s.room = room;
    s.error = None;
    open_panel(s, "room", None);
}

pub(super) fn speaker<'a>(s: &'a State, room: &Value, message: &Value) -> Option<&'a Value> {
    let id = message["speaker"].as_str()?;
    if !room.list("members").iter().any(|m| m == id) {
        return None;
    }
    s.bots.iter().find(|bot| bot["id"] == id)
}

pub(super) fn commander<'a>(s: &'a State, room: &Value) -> Option<&'a Value> {
    if room["room_mode"] != COMMANDER {
        return None;
    }
    let id = room["coordination"]["commander"]
        .as_str()
        .or_else(|| room["members"].get(0)?.as_str())?;
    s.bots
        .iter()
        .find(|b| b["id"] == id && !b["members"].is_array())
}

pub(super) fn title(s: &State) -> &'static str {
    if s.room.choosing_lead {
        "指定指挥官"
    } else if s.room.id.is_some() {
        "成员和名称"
    } else {
        "新建协作"
    }
}

fn edited(s: &State) -> Option<&Value> {
    let id = s.room.id.as_ref()?;
    s.bots.iter().find(|b| b["id"] == *id)
}

/// The Bot that led the plan was deleted: saving names a new one, whatever the plan was doing.
fn lead_gone(s: &State) -> bool {
    edited(s).is_some_and(|room| {
        let lead = &room["coordination"]["commander"];
        lead.is_string() && !room.list("members").contains(lead)
    })
}

fn members_frozen(s: &State) -> bool {
    !s.room.needs_lead
        && s.room.id.is_some()
        && !lead_gone(s)
        && !edited(s)
            .is_some_and(|b| matches!(b["coordination"]["phase"].as_str(), Some("idle" | "done")))
}

fn request(s: &State) -> Option<Action> {
    let room = &s.room;
    let name = room.name.text.trim();
    let rename = name != room.original_name;
    let reseat = room.needs_lead || lead_gone(s) || room.members != room.original_members;
    if !s.ready
        || s.busy
        || !(FEWEST..=MOST).contains(&room.members.len())
        || (reseat && members_frozen(s))
        || (room.id.is_some() && (name.is_empty() || !(rename || reseat)))
        || name.chars().count() > 30
        || room.members.iter().any(|id| {
            !s.bots
                .iter()
                .any(|bot| bot["id"] == *id && eligible(bot, room.original_members.contains(id)))
        })
    {
        return None;
    }
    Some(Action::SaveRoom {
        id: room.id.clone(),
        name: name.to_owned(),
        members: room.members.clone(),
        rename,
        reseat,
        upgrade: room.needs_lead,
    })
}

fn save(s: &mut State) {
    if s.panel.as_deref() != Some("room") {
        return;
    }
    if !s.room.is_new() && !s.room.needs_lead && s.room.choosing_lead {
        s.room.previous_members = None;
        s.room.choosing_lead = false;
        return;
    }
    if s.busy || !s.ready {
        return;
    }
    let name = s.room.name.text.trim();
    if s.room.id.is_some() && name.is_empty() {
        super::field::ask_for(s, "room-name", |s| &mut s.room.name);
        return;
    }
    if name.chars().count() > 30 || name.len() > 100 {
        return;
    }
    if s.room.members.len() < FEWEST {
        s.room.missing_members = true;
        return;
    }
    if let Some(action) = request(s) {
        if (s.room.is_new() || s.room.needs_lead) && !s.room.choosing_lead {
            s.room.previous_members = Some(s.room.members.clone());
            s.room.choosing_lead = true;
        } else {
            s.dispatch(action);
        }
    }
}

pub(super) fn close(s: &mut State) {
    if !s.busy {
        s.room = RoomDraft::default();
        s.panel = None;
        s.error = None;
    }
}

fn member_model_tag(s: &State, bot: &Value, k: &Kit, show: bool, selected: bool) -> Option<El> {
    if !show {
        return None;
    }
    let (source, model) = super::panels::reply_model(s, bot, None)?;
    Some(
        row()
            .center_y()
            .gap(4.0)
            .max_w(136.0)
            .min_w(0.0)
            .child(super::panels::providers::provider_mark_at(&source, k, 14.0))
            .child(
                text(model)
                    .font(font(k, 12.0, 400.0))
                    .color(crate::theme::row_caption(k, selected))
                    .min_w(0.0)
                    .max_lines(1)
                    .truncate(),
            ),
    )
}

pub(super) fn panel(s: &State, k: &Kit) -> El {
    let room = &s.room;
    let editing = room.id.is_some();
    let choosing = room.choosing_lead;
    let frozen = members_frozen(s);
    let full = room.members.len() >= MOST;
    let can_remove = room.members.len() > FEWEST;
    let show_models = super::island_dock::window_width(s) >= 360.0;
    let mut list = Vec::new();
    let mut free = Vec::new();
    let mut available = false;
    for bot in &s.bots {
        let Some(id) = bot["id"].as_str() else {
            continue;
        };
        let selected = room.members.iter().any(|member| member == id);
        if !selected && (choosing || frozen || !eligible(bot, false)) {
            continue;
        }
        let name = bot["name"].as_str().unwrap_or("Bot");
        let member = id.to_owned();
        let leader = (!room.needs_lead || choosing) && room.members.first() == Some(&member);
        if choosing {
            list.push(
                super::list_row::pressable_with_corner(k, leader, crate::theme::radius::XS)
                    .key(format!("room-lead-{id}"))
                    .role("radio")
                    .checked(leader)
                    .label(name)
                    .min_h(36.0)
                    .px(10.0)
                    .gap(10.0)
                    .child(crate::art::avatar(s, bot, 24.0, k.dark))
                    .child(
                        text(name)
                            .font(font(k, 14.0, 500.0))
                            .color(k.c.text_base)
                            .grow(1.0)
                            .min_w(0.0)
                            .max_lines(1)
                            .truncate(),
                    )
                    .children(member_model_tag(s, bot, k, show_models, leader))
                    .child(
                        rune::icon(&icons::CHECK, 16.0)
                            .color(k.c.text_accent)
                            .opacity(if leader { 1.0 } else { 0.0 })
                            .a11y_hidden(),
                    )
                    .disabled(s.busy)
                    .on_press(move |s: &mut State| {
                        if !s.busy
                            && let Some(at) = s.room.members.iter().position(|id| id == &member)
                        {
                            let id = s.room.members.remove(at);
                            s.room.members.insert(0, id);
                        }
                    }),
            );
            continue;
        }
        if !editing {
            let disabled = s.busy || (!selected && full);
            list.push(
                super::list_row::pressable_with_corner(k, selected, crate::theme::radius::XS)
                    .key(format!("room-member-{id}"))
                    .role("checkbox")
                    .checked(selected)
                    .label(genmubot_client_core::i18n::t("选中 {0}", &[name]))
                    .min_h(36.0)
                    .px(10.0)
                    .gap(10.0)
                    .disabled(disabled)
                    .child(crate::art::avatar(s, bot, 24.0, k.dark))
                    .child(
                        text(name)
                            .font(font(k, 14.0, 500.0))
                            .color(k.c.text_base)
                            .grow(1.0)
                            .min_w(0.0)
                            .max_lines(1)
                            .truncate(),
                    )
                    .children(member_model_tag(s, bot, k, show_models, selected))
                    .child(check_mark(k, selected))
                    .on_press(move |s: &mut State| {
                        if s.busy {
                            return;
                        }
                        if let Some(at) = s.room.members.iter().position(|id| id == &member) {
                            s.room.members.remove(at);
                        } else if s.room.members.len() < MOST {
                            s.room.members.push(member.clone());
                            if s.room.members.len() >= FEWEST {
                                s.room.missing_members = false;
                            }
                        }
                    }),
            );
            continue;
        }
        if !selected {
            available = true;
            if room.adding {
                let disabled = s.busy || full;
                free.push(
                    super::list_row::pressable_with_corner(k, false, crate::theme::radius::XS)
                        .key(format!("room-member-{id}"))
                        .role("button")
                        .label(genmubot_client_core::i18n::t("选中 {0}", &[name]))
                        .min_h(44.0)
                        .px(10.0)
                        .gap(10.0)
                        .disabled(disabled)
                        .child(crate::art::avatar(s, bot, 32.0, k.dark))
                        .child(
                            text(name)
                                .font(font(k, 14.0, 500.0))
                                .color(k.c.text_base)
                                .grow(1.0)
                                .min_w(0.0)
                                .max_lines(1)
                                .truncate(),
                        )
                        .children(member_model_tag(s, bot, k, show_models, false))
                        .child(
                            rune::icon(&icons::PLUS, 16.0)
                                .color(k.c.text_accent)
                                .a11y_hidden(),
                        )
                        .on_press(move |s: &mut State| {
                            if !s.busy
                                && s.room.members.len() < MOST
                                && !s.room.members.contains(&member)
                            {
                                s.room.members.push(member.clone());
                                if s.room.members.len() >= FEWEST {
                                    s.room.missing_members = false;
                                }
                                if s.room.members.len() >= MOST {
                                    s.room.adding = false;
                                }
                            }
                        }),
                );
            }
            continue;
        }
        let control = if leader {
            row()
                .center_y()
                .gap(8.0)
                .child(
                    text(tr("指挥官"))
                        .font(font(k, 12.0, 400.0))
                        .color(k.c.text_muted),
                )
                .children((!frozen && room.members.len() >= FEWEST).then(|| {
                    compact_off("room-choose-lead", tr("指定指挥官"), k, s.busy, |s| {
                        s.room.previous_members = Some(s.room.members.clone());
                        s.room.choosing_lead = true;
                    })
                }))
        } else if frozen {
            el()
        } else {
            let remove_key = super::icon_key::icon_key_corner(
                format!("room-remove-{id}"),
                genmubot_client_core::i18n::t("将 {0} 移出协作", &[name]),
                &icons::X,
                28.0,
                crate::theme::radius::XS,
                k,
                super::icon_key::Look::default().disabled(s.busy || !can_remove),
                move |s| {
                    if s.room.members.len() > FEWEST {
                        s.room.members.retain(|id| id != &member);
                    }
                },
            );
            if !can_remove {
                remove_key.help(genmubot_client_core::i18n::t(
                    "至少保留 {0} 位",
                    &[&FEWEST.to_string()],
                ))
            } else {
                remove_key
            }
        };
        list.push(
            row()
                .center_y()
                .gap(10.0)
                .min_h(36.0)
                .px(10.0)
                .child(crate::art::avatar(s, bot, 24.0, k.dark))
                .child(
                    text(name)
                        .font(font(k, 14.0, 500.0))
                        .color(k.c.text_base)
                        .grow(1.0)
                        .min_w(0.0)
                        .max_lines(1)
                        .truncate(),
                )
                .child(control),
        );
    }

    let trimmed_name = room.name.text.trim();
    let missing_name = editing && trimmed_name.is_empty();
    let name_too_long = trimmed_name.chars().count() > 30 || trimmed_name.len() > 100;
    let mut fields = col().gap(8.0);
    if !choosing {
        let field_state = super::field::state(s, "room-name", &room.name);
        let name_invalid = missing_name || name_too_long || field_state.invalid;
        let name_input = crate::theme::well_state(
            k,
            TextInput::new(&room.name)
                .label(tr("协作名称"))
                .width(None)
                .disabled(s.busy)
                .invalid(name_invalid)
                .on_edit(|s: &mut State| &mut s.room.name)
                .on_change(|s: &mut State, _| {
                    let edit = &mut s.room.name;
                    let mut end = edit.text.len();
                    for (count, (index, ch)) in edit.text.char_indices().enumerate() {
                        if count == 30 || index + ch.len_utf8() > 100 {
                            end = index;
                            break;
                        }
                    }
                    if end < edit.text.len() {
                        edit.replace_text(edit.text[..end].to_owned());
                    }
                })
                .on_submit(|s: &mut State, _| save(s))
                .plain()
                .build(k),
            crate::theme::Field::new(room.name.focused)
                .invalid(name_invalid)
                .disabled(s.busy),
        )
        .key("room-name");
        let mut name_card = crate::theme::card(k)
            .padding(10.0)
            .gap(6.0)
            .child(super::field::field(k, tr("协作名称"), !editing, name_input));
        if missing_name {
            name_card = name_card
                .child(super::field::field_error(k, tr("请填写协作名称")).key("room-name-hint"));
        } else if name_too_long {
            name_card = name_card.child(
                super::field::field_error(k, tr("名称不能超过 30 个字符")).key("room-name-hint"),
            );
        }
        fields = fields.child(name_card);
        let mut header_end = row().center_y().gap(8.0);
        if editing && available && !full && !frozen {
            header_end = header_end.child(icon_button_off(
                "room-add",
                tr("添加成员"),
                &icons::PLUS,
                super::panels::heading_key(s),
                k,
                s.busy,
                |s| s.room.adding = !s.room.adding,
            ));
        }
        let mut members_section = col().gap(6.0).child(
            row()
                .w_full()
                .center_y()
                .flex_wrap()
                .justify_between()
                .gap(8.0)
                .child(
                    text(tr("协作成员"))
                        .font(font(k, 13.0, 500.0))
                        .color(k.c.text_base),
                )
                .child(header_end),
        );
        if frozen {
            members_section = members_section.child(
                crate::theme::card(k)
                    .key("room-members-frozen")
                    .px(12.0)
                    .py(8.0)
                    .child(
                        text(genmubot_client_core::i18n::t_server(
                            "当前协作不能更换指挥官或成员",
                        ))
                        .font(font(k, 12.0, 400.0))
                        .color(k.c.text_muted)
                        .wrap_anywhere(),
                    ),
            );
        }
        if room.missing_members && room.members.len() < FEWEST {
            members_section = members_section.child(
                super::field::field_error(
                    k,
                    genmubot_client_core::i18n::t(
                        "至少选择 {0} 位（最多 {1} 位）",
                        &[&FEWEST.to_string(), &MOST.to_string()],
                    ),
                )
                .key("room-members-hint"),
            );
        }
        members_section = members_section.child(
            crate::theme::card(k)
                .key("room-members")
                .role("group")
                .label(tr("协作成员"))
                .px(4.0)
                .py(2.0)
                .child(super::divided(k, list)),
        );
        if editing && available && !full && !frozen && room.adding && !free.is_empty() {
            members_section = members_section.child(
                crate::theme::card(k)
                    .px(4.0)
                    .py(2.0)
                    .child(super::divided(k, free)),
            );
        }
        fields = fields.child(members_section);
    } else {
        if !room.name.text.trim().is_empty() {
            fields = fields.child(
                text(room.name.text.trim())
                    .font(font(k, 14.0, 500.0))
                    .color(k.c.text_base)
                    .wrap_anywhere(),
            );
        }
        fields = fields.child(
            crate::theme::card(k)
                .key("room-members")
                .role("radiogroup")
                .label(tr("指定指挥官"))
                .px(4.0)
                .py(2.0)
                .child(super::divided(k, list)),
        );
    }
    if let Some(room_id) = room.id.clone()
        && s.bots
            .iter()
            .any(|b| b["id"].as_str() == Some(room_id.as_str()) && b["hidden"] == true)
    {
        fields = fields.child(
            crate::theme::card(k).px(12.0).py(10.0).child(
                row()
                    .w_full()
                    .center_y()
                    .flex_wrap()
                    .gap(8.0)
                    .child(
                        text(tr("此协作已从列表隐藏"))
                            .font(font(k, 12.0, 400.0))
                            .color(k.c.text_muted)
                            .min_w(0.0)
                            .wrap_anywhere()
                            .grow(1.0),
                    )
                    .child(compact_off(
                        "room-unhide",
                        tr("放回侧边栏"),
                        k,
                        s.busy || !s.ready,
                        move |s| {
                            s.dispatch(Action::BotOperation(
                                crate::bot_operations::BotAction::SetHidden {
                                    bot: room_id.clone(),
                                    hidden: false,
                                },
                            ));
                        },
                    )),
            ),
        );
    }
    if let Some(error) = &s.error {
        fields = fields.child(super::notice::danger(k, error.as_str()));
    }
    col()
        .key("room-dialog")
        .h_full()
        .min_h(0.0)
        .padding(16.0)
        .gap(12.0)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.0)
                .child(
                    text(tr(title(s)))
                        .font(crate::theme::title_font(s, k))
                        .color(k.c.text_base)
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(icon_button_off(
                    "room-close",
                    tr("关闭面板"),
                    &icons::X,
                    28.0,
                    k,
                    s.busy,
                    close,
                )),
        )
        .child(super::parts::dialog_scroll(
            k,
            crate::theme::ring_room(
                col()
                    .grow(1.0)
                    .min_h(0.0)
                    .scroll(rune::ScrollSpec {
                        stick_bottom: false,
                    })
                    .child(fields),
            ),
        ))
        .child(
            row()
                .gap(8.0)
                .justify_end()
                .child(ghost_off(
                    "room-cancel",
                    tr(if choosing { "上一步" } else { "取消" }),
                    k,
                    s.busy,
                    |s| {
                        if s.room.choosing_lead {
                            if let Some(previous) = s.room.previous_members.take() {
                                s.room.members = previous;
                            }
                            s.room.choosing_lead = false;
                        } else {
                            close(s)
                        }
                    },
                ))
                .child(
                    crate::theme::Button::new(tr(if !choosing && (!editing || room.needs_lead) {
                        "下一步"
                    } else if editing && choosing && !room.needs_lead {
                        "选择"
                    } else if editing {
                        "保存"
                    } else {
                        "新建协作"
                    }))
                    .variant(ButtonVariant::Submit)
                    .disabled(if editing && choosing && !room.needs_lead {
                        s.busy
                    } else if !s.ready || s.busy || name_too_long {
                        true
                    } else if !editing {
                        room.members.len() > MOST
                    } else {
                        request(s).is_none() && !missing_name && room.members.len() >= FEWEST
                    })
                    .on_press(save)
                    .build(k)
                    .key("room-save"),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};
    use serde_json::json;

    fn tap(rt: &mut Runtime<State>, key: &str) {
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    }

    #[test]
    fn commander_back_restores_previous_lead_and_open_filters_deleted_bots() {
        let mut s = State {
            ready: true,
            bots: vec![
                json!({"id": "a", "name": "Alpha"}),
                json!({"id": "b", "name": "Beta"}),
                json!({"id": "c", "name": "Gamma"}),
                json!({
                    "id": "room-1",
                    "name": "Design",
                    "room_mode": COMMANDER,
                    "members": ["a", "b", "deleted-bot"],
                    "coordination": {"phase": "idle", "commander": "a"}
                }),
            ],
            ..State::default()
        };
        open(&mut s, Some("room-1"));
        assert_eq!(s.room.members, vec!["a", "b"]);
        assert!(request(&s).is_some());

        let mut rt = Runtime::new(
            s,
            |s, _| panel(s, &crate::theme::kit(false)),
            (460.0, 640.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        tap(&mut rt, "room-choose-lead");
        assert!(rt.state.room.choosing_lead);
        let name_width = |rt: &mut Runtime<State>| {
            rt.settle_all();
            rt.frame(0.0);
            rt.elements()
                .into_iter()
                .find(|e| {
                    e.path.contains("room-lead-a/")
                        && !e.exiting
                        && e.text.as_deref() == Some("Alpha")
                })
                .unwrap()
                .rect[2]
        };
        let before = name_width(&mut rt);
        assert!(before > 0.0);
        tap(&mut rt, "room-lead-b");
        assert_eq!(rt.state.room.members, vec!["b", "a"]);
        assert_eq!(name_width(&mut rt), before);

        // Going back reverts the uncommitted commander choice.
        tap(&mut rt, "room-cancel");
        assert!(!rt.state.room.choosing_lead);
        assert_eq!(rt.state.room.members, vec!["a", "b"]);
    }

    #[test]
    fn room_validation_enforces_utf8_limit_frozen_notice_and_lit_next_feedback() {
        let mut s = State {
            ready: true,
            bots: vec![
                json!({"id": "a", "name": "Alpha"}),
                json!({"id": "b", "name": "Beta"}),
            ],
            ..State::default()
        };
        open(&mut s, None);
        let mut rt = Runtime::new(
            s,
            |s, _| panel(s, &crate::theme::kit(false)),
            (460.0, 640.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        // Next stays lit with < 2 members and reveals missing-member hint on press.
        let save_el = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("room-save"))
            .unwrap();
        assert!(!save_el.disabled);
        tap(&mut rt, "room-save");
        assert!(rt.find("room-members-hint").is_some());
        assert!(!rt.state.room.choosing_lead);

        // 26 4-byte emoji exceed 100 UTF-8 bytes even though char count is under 30.
        rt.update(|s, _| {
            s.room.name.replace_text("🚀".repeat(26));
        });
        rt.frame(0.0);
        assert!(rt.find("room-name-hint").is_some());

        // Active coordination phase shows the carded frozen-members notice.
        rt.update(|s, _| {
            s.bots.push(json!({
                "id": "room-2",
                "name": "Active",
                "room_mode": COMMANDER,
                "members": ["a", "b"],
                "coordination": {"phase": "running", "commander": "a"}
            }));
            open(s, Some("room-2"));
        });
        rt.frame(0.0);
        assert!(rt.find("room-members-frozen").is_some());
    }
}
