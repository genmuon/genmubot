//! The workbench's group creation and member editor.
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
    adding: bool,
    choosing_lead: bool,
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
        room.members = room.original_members.clone();
        room.needs_lead = bot["room_mode"] != COMMANDER;
        room.choosing_lead = room.needs_lead
            && room.members.len() >= FEWEST
            && room
                .members
                .iter()
                .all(|id| s.bots.iter().any(|b| b["id"] == *id && eligible(b, true)));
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
        "创建协作"
    }
}

fn members_frozen(s: &State) -> bool {
    !s.room.needs_lead
        && s.room.id.as_ref().is_some_and(|id| {
            !s.bots.iter().any(|b| {
                b["id"] == *id
                    && matches!(b["coordination"]["phase"].as_str(), Some("idle" | "done"))
            })
        })
}

fn request(s: &State) -> Option<Action> {
    let room = &s.room;
    let name = room.name.text.trim();
    let rename = name != room.original_name;
    let reseat = room.needs_lead || room.members != room.original_members;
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
        s.room.choosing_lead = false;
        return;
    }
    if let Some(action) = request(s) {
        if (s.room.is_new() || s.room.needs_lead) && !s.room.choosing_lead {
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

pub(super) fn panel(s: &State, k: &Kit) -> El {
    let room = &s.room;
    let editing = room.id.is_some();
    let choosing = room.choosing_lead;
    let frozen = members_frozen(s);
    let full = room.members.len() >= MOST;
    let can_remove = room.members.len() > FEWEST;
    let mut list = Vec::new();
    let mut free = Vec::new();
    let group = col()
        .key("room-members")
        .role("group")
        .label(tr("协作成员"));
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
                super::list_row::pressable(k, leader)
                    .key(format!("room-lead-{id}"))
                    .role("radio")
                    .checked(leader)
                    .label(name)
                    .min_h(44.)
                    .child(crate::art::avatar(s, bot, 30., k.dark))
                    .child(
                        text(name)
                            .font(font(k, 14., 500.))
                            .color(k.c.text_base)
                            .grow(1.)
                            .min_w(0.)
                            .truncate(),
                    )
                    .children(leader.then(|| rune::icon(&icons::CHECK, 16.).color(k.c.text_accent)))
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
        let control = if editing && leader {
            row()
                .center_y()
                .gap(6.0)
                .child(
                    text(tr("指挥官"))
                        .font(font(k, 12., 500.))
                        .color(k.c.text_accent),
                )
                .children((!frozen && room.members.len() >= FEWEST).then(|| {
                    button_off("room-choose-lead", tr("指定指挥官"), k, s.busy, |s| {
                        s.room.choosing_lead = true;
                    })
                }))
        } else if frozen {
            el()
        } else if editing && selected {
            icon_button_off(
                format!("room-remove-{id}"),
                genmubot_client_core::i18n::t("将 {0} 移出协作", &[name]),
                &icons::X,
                28.0,
                k,
                s.busy || !can_remove,
                move |s| {
                    if s.room.members.len() > FEWEST {
                        s.room.members.retain(|id| id != &member);
                    }
                },
            )
        } else {
            button_off(
                format!("room-member-{id}"),
                if editing { tr("添加") } else { String::new() },
                k,
                s.busy || (!selected && full),
                move |s| {
                    if let Some(at) = s.room.members.iter().position(|id| id == &member) {
                        s.room.members.remove(at);
                    } else if s.room.members.len() < MOST {
                        s.room.members.push(member.clone());
                        if s.room.members.len() >= MOST {
                            s.room.adding = false;
                        }
                    }
                },
            )
            .children((!editing).then(|| check_mark(k, selected)))
            .role(if editing { "button" } else { "checkbox" })
            .checked(selected)
            .label(genmubot_client_core::i18n::t("选中 {0}", &[name]))
        };
        let entry = row()
            .center_y()
            .gap(8.0)
            .min_h(36.0)
            .px(4.0)
            .child(crate::art::avatar(s, bot, 24.0, k.dark))
            .child(
                text(name)
                    .font(font(k, 13.0, 500.0))
                    .color(k.c.text_base)
                    .grow(1.0)
                    .wrap_anywhere(),
            )
            .child(control);
        if editing && !selected {
            available = true;
            if room.adding {
                free.push(entry);
            }
        } else {
            list.push(entry);
        }
    }
    if editing && available && !full && !frozen {
        list.push(
            button_off("room-add", tr("添加成员"), k, s.busy, |s| {
                s.room.adding = !s.room.adding
            })
            .self_start(),
        );
        if room.adding {
            list.extend(free);
        }
    }
    let missing_name = editing && room.name.text.trim().is_empty();
    let mut fields = col().gap(4.0);
    if !choosing {
        fields = fields
            .child(
                text(tr(if editing {
                    "协作名称"
                } else {
                    "协作名称（选填）"
                }))
                .font(font(k, 13.0, 500.0))
                .color(k.c.text_base),
            )
            .child(
                crate::theme::well_state(
                    k,
                    TextInput::new(&room.name)
                        .label(tr("协作名称"))
                        .width(None)
                        .disabled(s.busy)
                        .invalid(missing_name)
                        .on_edit(|s: &mut State| &mut s.room.name)
                        .on_change(|s: &mut State, _| {
                            let edit = &mut s.room.name;
                            if let Some((end, _)) = edit.text.char_indices().nth(30) {
                                edit.replace_text(edit.text[..end].to_owned());
                            }
                        })
                        .on_submit(|s: &mut State, _| save(s))
                        .plain()
                        .build(k),
                    crate::theme::Field::new(room.name.focused)
                        .invalid(missing_name)
                        .disabled(s.busy),
                )
                .key("room-name"),
            )
            .children(missing_name.then(|| {
                text(tr("请填写协作名称"))
                    .key("room-name-hint")
                    .font(font(k, 12.0, 400.0))
                    .color(crate::theme::danger(k))
                    .wrap_anywhere()
            }))
            .child(crate::theme::hairline(k));
        fields = fields.child(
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
                .child(
                    text(if room.members.len() < FEWEST {
                        genmubot_client_core::i18n::t(
                            "至少选择 {0} 位（最多 {1} 位）",
                            &[&FEWEST.to_string(), &MOST.to_string()],
                        )
                    } else if editing && room.members.len() == FEWEST {
                        format!(
                            "{} / {} · {}",
                            room.members.len(),
                            MOST,
                            genmubot_client_core::i18n::t(
                                "至少保留 {0} 位",
                                &[&FEWEST.to_string()],
                            )
                        )
                    } else {
                        format!("{} / {}", room.members.len(), MOST)
                    })
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.text_muted)
                    .min_w(0.0)
                    .wrap_anywhere(),
                ),
        );
    } else if !room.name.text.trim().is_empty() {
        fields = fields.child(
            text(room.name.text.trim())
                .font(font(k, 14., 500.))
                .color(k.c.text_base)
                .wrap_anywhere(),
        );
    }
    fields = fields.child(group.child(super::divided(k, list).gap(0.5)));
    if let Some(room_id) = room.id.clone()
        && s.bots
            .iter()
            .any(|b| b["id"].as_str() == Some(room_id.as_str()) && b["hidden"] == true)
    {
        fields = fields.child(crate::theme::hairline(k)).child(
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
                .child(button_off(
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
        .gap(10.0)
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
                        "确定"
                    } else if editing {
                        "保存"
                    } else {
                        "创建协作"
                    }))
                    .variant(ButtonVariant::Submit)
                    .disabled(if editing && choosing && !room.needs_lead {
                        s.busy
                    } else {
                        request(s).is_none()
                    })
                    .on_press(save)
                    .build(k)
                    .key("room-save"),
                ),
        )
}
