//! Local changes to a reply are scoped like drafts. They never go to the Bot, the connector
//! or a widget's program. A device keeps the most recently edited cards, not a chat archive.
use super::*;

const PIN_BYTES: usize = 384 * 1024;
const RECENT: usize = 128;
const EDIT_BYTES: usize = 128 * 1024;

#[derive(Default)]
pub(crate) struct Replies {
    fields: VecDeque<(String, Value)>,
    pub(in crate::view) pins: Vec<Value>,
    pub(in crate::view) preview: Option<std::sync::Arc<Value>>,
    pub(crate) revision: u64,
}

impl Replies {
    pub(super) fn values(&self, id: &str) -> Option<&Value> {
        self.fields
            .iter()
            .rev()
            .find(|(key, _)| key == id)
            .map(|(_, v)| v)
    }

    pub(super) fn set(&mut self, id: &str, field: &str, value: Value) {
        if !valid_value(&value) || self.values(id).is_some_and(|v| v[field] == value) {
            return;
        }
        let mut entry = self
            .fields
            .iter()
            .position(|(key, _)| key == id)
            .and_then(|i| self.fields.remove(i))
            .unwrap_or_else(|| (id.to_owned(), json!({})));
        entry.1[field] = value;
        self.fields.push_back(entry);
        if self.fields.len() > RECENT {
            self.fields.pop_front();
        }
        self.revision = self.revision.wrapping_add(1);
    }

    pub(crate) fn saved(&self) -> Value {
        let mut left = EDIT_BYTES;
        let mut edits = Vec::new();
        for pair in self.fields.iter().rev() {
            let Ok(bytes) = serde_json::to_vec(pair) else {
                continue;
            };
            if bytes.len() <= left {
                left -= bytes.len();
                edits.push(pair);
            }
        }
        edits.reverse();
        json!({"edits":edits,"pins":self.pins})
    }

    pub(crate) fn restore(saved: &Value) -> Self {
        let mut cards = Self::default();
        for entry in saved.list("edits").iter().take(RECENT) {
            let Some(id) = entry[0]
                .as_str()
                .filter(|s| s.starts_with("reply-") && s.len() <= 80)
            else {
                continue;
            };
            if let Some(map) = entry[1].as_object() {
                for (key, value) in map.iter().take(reply::MAX_FIELDS) {
                    if reply::field_key(&Value::String(key.clone())) {
                        cards.set(id, key, value.clone());
                    }
                }
            }
        }
        let mut remaining = PIN_BYTES;
        for pin in saved.list("pins").iter().take(64) {
            if pin["kind"] == "reply"
                && pin["bot_id"].is_string()
                && pin["chat_id"].is_string()
                && pin["id"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("reply-") && s.len() <= 80)
                && pin["source"].as_str().is_some_and(|s| {
                    s.len() <= reply::MAX_BYTES && !crate::composition::protected_chat_text(s)
                })
                && cards.pin(pin["id"].as_str().unwrap_or_default()).is_none()
                && let Some(left) = remaining.checked_sub(pin_bytes(pin))
            {
                remaining = left;
                cards.pins.push(pin.clone());
            }
        }
        cards
    }

    pub(in crate::view) fn pin(&self, id: &str) -> Option<&Value> {
        self.pins
            .iter()
            .chain(self.preview.as_deref())
            .find(|p| p["id"] == id)
    }

    pub(in crate::view) fn retain_access(&mut self, bots: &[Value]) {
        let count = self.pins.len();
        self.pins.retain(|pin| can_access(bots, pin));
        if count != self.pins.len() {
            self.revision = self.revision.wrapping_add(1);
        }
    }
}

// In group conversations only an actual member may claim authorship. A stale
// speaker must never select whichever personal connector happens to be open.
pub(super) fn author<'a>(bots: &'a [Value], chat: &str, speaker: Option<&str>) -> Option<&'a str> {
    let bot = bots.iter().find(|b| b["id"] == chat)?;
    if let Some(members) = bot["members"].as_array() {
        let speaker = speaker?;
        if !members.iter().any(|id| id == speaker) {
            return None;
        }
        return bots.iter().find(|b| b["id"] == speaker)?["id"].as_str();
    }
    if speaker.is_some_and(|id| id != chat) || bot["provider"] == "room" {
        return None;
    }
    bot["id"].as_str()
}

fn can_access(bots: &[Value], pin: &Value) -> bool {
    let Some(chat) = pin["chat_id"].as_str() else {
        return false;
    };
    let Some(owner) = pin["bot_id"].as_str() else {
        return false;
    };
    author(bots, chat, Some(owner)) == Some(owner)
}

fn valid_value(value: &Value) -> bool {
    value.is_number()
        || value.is_boolean()
        || value.as_str().is_some_and(|v| {
            v.len() <= reply::INPUT_BYTES && !crate::composition::protected_chat_text(v)
        })
}

pub(super) fn reset(s: &mut State, id: &str) {
    s.replies.fields.retain(|(key, _)| key != id);
    s.edits
        .retain(|key, _| !key.starts_with(&format!("{id}\n")));
    s.replies.revision = s.replies.revision.wrapping_add(1);
}

fn pin_bytes(pin: &Value) -> usize {
    serde_json::to_vec(pin).map_or(PIN_BYTES + 1, |b| b.len())
}

// A button can ask the host to open an object, never to perform a connector write. Resolve
// the original Bot again at click time, including for a detached pane over another chat.
fn open_object(s: &mut State, owner: &str, p: &Value, body: &str) -> bool {
    let Some(bot) = s.bots.iter().find(|b| b["id"] == owner && s.ready) else {
        return false;
    };
    match p["action"].as_str() {
        Some("github") => {
            let Some(repo) = p["repo"]
                .as_str()
                .filter(|r| crate::view::repositories::valid_repo(r))
            else {
                return false;
            };
            let Some(number) = p["number"].as_u64().filter(|n| *n > 0) else {
                return false;
            };
            if bot["connectors"]
                .as_array()
                .is_some_and(|apps| !apps.iter().any(|id| id == "github"))
                || bot["github_repos"].as_array().is_some_and(|repos| {
                    !repos.iter().any(|item| {
                        item.as_str()
                            .is_some_and(|name| name.eq_ignore_ascii_case(repo))
                    })
                })
            {
                return false;
            }
            let kind = if bot["team"].is_object() {
                "team-github"
            } else {
                "github"
            };
            crate::view::connector_widget::open_reply_pull(s, kind, repo, number)
        }
        Some("mail" | "reply") => {
            let (Some(account), Some(address), Some(folder), Some(uid)) = (
                p["mailbox"].as_str(),
                p["address"].as_str().filter(|a| !a.is_empty()),
                p["folder"].as_str(),
                p["id"].as_str(),
            ) else {
                return false;
            };
            let Some(b) = s.mail.boxes.get(account) else {
                return false;
            };
            let switch = b.folder != folder;
            let destination = b.folders.iter().find(|f| f.name == folder);
            if s.mail.session.is_none()
                || s.mail.session != s.backend_session
                || b.needs_refresh
                || b.relogin
                || (switch && destination.is_none())
                || crate::mail_operations::encode_id(uid).is_err()
                || (!b.pop() && uid.parse::<u32>().is_err())
                || !island(s, account).is_some_and(|v| v["kind"] == "mail")
                || !b.status.as_ref().is_some_and(|status| {
                    status.address.as_deref() == Some(address) && status.allows_bot(owner)
                })
            {
                return false;
            }
            // IDs are local to a folder. A Bot may have found a message beyond the
            // current page. Use the normal verified read, even for matching IDs in it.
            let loaded = !switch && b.letter.as_ref().is_some_and(|l| l.id == uid);
            let reply = p["action"] == "reply";
            if reply
                && (destination.and_then(|f| f.role.as_deref()) == Some("drafts")
                    || s.mail.drafts.contains_key(account)
                    || crate::composition::protected_chat_text(body))
            {
                return false;
            }
            s.mail.activate(Some(account.to_owned()));
            if switch {
                s.mail.folder(folder.to_owned());
            }
            if !loaded {
                s.mail.read_letter(
                    uid.to_owned(),
                    Some(crate::mail_operations::CardRead {
                        owner: owner.to_owned(),
                        proposal: reply.then(|| body.to_owned()),
                    }),
                );
            } else if reply && !s.mail.propose_reply(body) {
                return false;
            }
            crate::view::mail::open_card(s);
            true
        }
        _ => false,
    }
}

fn draft_text<'a>(node: &'a Value, key: &str) -> Option<&'a str> {
    if node["t"] == "input" && node["p"]["key"] == key {
        return node["p"]["value"].as_str();
    }
    node.list("c").iter().find_map(|c| draft_text(c, key))
}

pub(super) fn button(
    s: &State,
    k: &Kit,
    id: &str,
    root: &Arc<Value>,
    owner: &str,
    p: &Value,
) -> El {
    use crate::theme::Button;
    use rune_kit::ButtonVariant;
    let id = id.to_owned();
    let session = s.backend_session;
    let b = match p["action"].as_str() {
        Some("reset") => Button::new(tr("恢复默认"))
            .disabled(s.replies.values(&id).is_none())
            .on_press(move |s| {
                if s.backend_session == session {
                    reset(s, &id)
                }
            }),
        Some("copy") => {
            let label = if s.copied(&id) {
                tr("已复制")
            } else {
                tr("复制")
            };
            let content = root.clone();
            Button::new(label).on_press_tx(move |s, tx| {
                if s.backend_session == session {
                    tx.copy(reply::markdown(&content));
                    s.mark_copied(&id);
                }
            })
        }
        Some(action @ ("github" | "mail" | "reply" | "widget")) => {
            let label = match action {
                "github" => tr("查看 PR"),
                "mail" => tr("查看邮件"),
                "reply" => tr("拟回复"),
                _ => tr("打开挂件"),
            };
            let pin = s.replies.pin(&id);
            let owner = owner.to_owned();
            let view = s.chat_view;
            let fixed = pin.is_some();
            let body = p["field"]
                .as_str()
                .and_then(|key| draft_text(root, key))
                .unwrap_or_default()
                .to_owned();
            let props = p.clone();
            Button::new(label)
                .disabled(!s.ready || owner.is_empty())
                .on_press_tx(move |s, tx| {
                    if s.backend_session != session || !s.ready {
                        return;
                    }
                    if fixed {
                        if !s
                            .replies
                            .pin(&id)
                            .is_some_and(|v| v["bot_id"] == owner && can_access(&s.bots, v))
                        {
                            return;
                        }
                    } else if s.chat_view != view
                        || s.selected
                            .as_deref()
                            .and_then(|chat| author(&s.bots, chat, Some(&owner)))
                            != Some(owner.as_str())
                    {
                        return;
                    }
                    let opened = if props["action"] == "widget" {
                        props["widget"]
                            .as_str()
                            .filter(|target| linked(s, target, &owner))
                            .is_some_and(|target| {
                                island_dock::show_related(s, target, tx);
                                true
                            })
                    } else {
                        open_object(s, &owner, &props, &body)
                    };
                    if !opened {
                        s.error = Some(
                            if props["action"] == "reply"
                                && props["mailbox"]
                                    .as_str()
                                    .is_some_and(|id| s.mail.drafts.contains_key(id))
                            {
                                tr("请先处理邮箱里未完成的草稿。")
                            } else {
                                tr("暂时打不开，请检查数据来源和访问权限。")
                            },
                        );
                    }
                })
        }
        _ => return el(),
    };
    // Copy and reset are the reader's own tools. Only a way onward is the main action.
    b.variant(
        if p["secondary"] == true || matches!(p["action"].as_str(), Some("reset" | "copy")) {
            ButtonVariant::Neutral
        } else {
            ButtonVariant::Submit
        },
    )
    .control_size(rune_kit::ControlSize::Small)
    .build(k)
}

/// Live data always belongs to an existing widget owned by this Bot. Keep its original
/// approval, connector identity, version checks and timers; a reply cannot supply code.
fn live_id<'a>(s: &State, root: &'a Value, owner: &str) -> Option<&'a str> {
    let id = root["p"]["live"].as_str()?;
    linked(s, id, owner).then_some(id)
}

fn linked(s: &State, id: &str, owner: &str) -> bool {
    !owner.is_empty() && island(s, id).is_some_and(|v| is_widget(v) && v["bot_id"] == owner)
}

pub(super) fn handle(s: &State, k: &Kit, id: &str, source: &str, root: &Value, owner: &str) -> El {
    let live = live_id(s, root, owner);
    let target = live.unwrap_or(id);
    let pinned = s.replies.pins.iter().any(|p| p["id"] == id);
    let new = (live.is_none() && !pinned).then(|| {
        let name = root["p"]["title"]
            .as_str()
            .or_else(|| root["p"]["label"].as_str())
            .unwrap_or_default()
            .chars()
            .filter(|c| !c.is_control())
            .take(64)
            .collect::<String>();
        std::sync::Arc::new(
            json!({"kind":"reply","id":id,"name":if name.is_empty(){tr("挂件")}else{name},
            "source":source,"bot_id":owner,"chat_id":s.selected}),
        )
    });
    let session = s.backend_session;
    let view = s.chat_view;
    let open = target.to_owned();
    let pin = new.clone();
    let label = if live.is_some() {
        tr("打开实时挂件")
    } else if pinned {
        tr("打开挂件")
    } else {
        tr("固定到侧边栏")
    };
    let glyph = if live.is_some() {
        &icons::REFRESH
    } else {
        &icons::PIN
    };
    let button = crate::view::icon_key::icon_key_tx(
        format!("answer-pin-{id}"),
        label,
        glyph,
        28.,
        k,
        if pinned {
            crate::view::icon_key::Look::accent()
        } else {
            Default::default()
        },
        move |s, tx| {
            if session != s.backend_session
                || view != s.chat_view
                || !s.ready
                || island_dock::ends_answer_drag(s, &open, tx)
            {
                return;
            }
            if pin.as_deref().is_none_or(|p| pin_card(s, p)) {
                island_dock::show(s, &open);
            }
        },
    );
    island_dock::answer_handle(s, button, target, new)
}

pub(in crate::view) fn pin_card(s: &mut State, pin: &Value) -> bool {
    let Some(id) = pin["id"].as_str() else {
        return false;
    };
    if s.selected.as_deref() != pin["chat_id"].as_str() || !s.ready || !can_access(&s.bots, pin) {
        return false;
    }
    if s.replies.pins.iter().any(|item| item["id"] == id) {
        return true;
    }
    if pin["source"]
        .as_str()
        .is_none_or(crate::composition::protected_chat_text)
    {
        s.error = Some(crate::composition::protected_chat_notice());
        return false;
    }
    if s.replies.pins.len() >= 64
        || s.replies.pins.iter().map(pin_bytes).sum::<usize>() + pin_bytes(pin) > PIN_BYTES
    {
        s.error = Some(tr("已固定的回复过多，请先移除不需要的挂件。"));
        return false;
    }
    s.replies.pins.push(pin.clone());
    s.replies.revision = s.replies.revision.wrapping_add(1);
    true
}

pub(in crate::view) fn pane(s: &State, k: &Kit, id: &str, room: f32) -> El {
    let Some(node) = s
        .replies
        .pin(id)
        .and_then(|p| p["source"].as_str())
        .and_then(|source| parsed(source, false, s.replies.values(id)))
    else {
        return text(tr("卡片没能显示"))
            .font(font(k, 13., 400.))
            .color(k.c.text_muted);
    };
    let owner = s
        .replies
        .pin(id)
        .filter(|p| can_access(&s.bots, p))
        .and_then(|p| p["bot_id"].as_str())
        .unwrap_or_default();
    nodes::answer(
        s,
        k,
        (&node, owner),
        id,
        &format!("pane-{id}"),
        room.max(120.),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_card_restore_bounds_local_fields_and_rechecks_access() {
        let mut s = State::default();
        crate::fixtures::chat(&mut s);
        let pin = json!({"kind":"reply","id":"reply-test","source":"[\"Test\"]","chat_id":"fixture-main","bot_id":"fixture-main"});
        let mut cards = Replies::restore(
            &json!({"pins":[pin,pin],"edits":[["reply-test",{"memo":"safe","bad\nkey":"rejected","oversized":"a".repeat(reply::INPUT_BYTES+1)}]]}),
        );
        assert_eq!(cards.pins.len(), 1);
        assert_eq!(cards.values("reply-test"), Some(&json!({"memo":"safe"})));
        cards.retain_access(&s.bots);
        assert_eq!(cards.pins.len(), 1);
        cards.retain_access(&[]);
        assert!(cards.pins.is_empty());
        for i in 0..RECENT + 1 {
            cards.set(&format!("reply-{i}"), "text", json!("x".repeat(2048)));
        }
        assert_eq!(cards.fields.len(), RECENT);
        let saved = cards.saved();
        assert!(saved.list("edits").len() < RECENT);
        assert_eq!(
            Replies::restore(&saved).values(&format!("reply-{RECENT}")),
            Some(&json!({"text":"x".repeat(2048)}))
        );
    }

    #[test]
    fn reply_card_rooms_require_a_current_speaker_in_the_originating_room() {
        let mut bots = vec![
            json!({"id":"room","provider":"room","members":["member"]}),
            json!({"id":"member"}),
            json!({"id":"other"}),
        ];
        let pin = json!({"chat_id":"room","bot_id":"member"});
        assert!(can_access(&bots, &pin));
        assert!(author(&bots, "room", None).is_none());
        assert!(author(&bots, "room", Some("other")).is_none());
        bots[0]["members"] = json!([]);
        assert!(!can_access(&bots, &pin));
        assert!(author(&bots, "member", Some("other")).is_none());
    }

    #[test]
    fn reply_card_personal_pr_needs_a_connection_but_no_pinned_widget() {
        let mut s = State::default();
        crate::fixtures::chat(&mut s);
        s.developer = true;
        s.boot["connectors"] = json!([{"id":"github","status":"connected"}]);
        let target = json!({"action":"github","repo":"app/demo","number":6});
        assert!(open_object(&mut s, "fixture-main", &target, ""));
        assert!(s.connector_widgets.pull.take().is_some());
        assert!(!s.islands.iter().any(|v| v["kind"] == "github"));
        s.boot["connectors"][0]["policy"] = json!("closed");
        assert!(!open_object(&mut s, "fixture-main", &target, ""));
        s.boot["connectors"][0]["policy"] = Value::Null;
        s.developer = false;
        assert!(!open_object(&mut s, "fixture-main", &target, ""));
    }

    #[test]
    fn reply_card_pr_uses_its_original_team_even_after_switching_bot() {
        let mut s = State::default();
        crate::fixtures::member_team_github(&mut s);
        s.bots[0]["team"] = json!({"owner":"fixture"});
        s.islands.push(json!({"id":"personal","kind":"github"}));
        s.selected = Some("fixture-work".into());
        let target = json!({"action":"github","repo":"team/wiki","number":21});
        assert!(!open_object(
            &mut s,
            "fixture-main",
            &json!({"action":"github","repo":"team/hidden","number":21}),
            ""
        ));
        assert!(!open_object(
            &mut s,
            "fixture-main",
            &json!({"action":"github","repo":"foo/bar/pull/2","number":21}),
            ""
        ));
        assert!(s.connector_widgets.pull.is_none());
        s.bots[0]["connectors"] = json!([]);
        assert!(!open_object(&mut s, "fixture-main", &target, ""));
        s.bots[0]["connectors"] = json!(["github"]);
        s.bots[0]["github_repos"] = json!(["team/other"]);
        assert!(!open_object(&mut s, "fixture-main", &target, ""));
        s.bots[0]["github_repos"] = json!(["Team/Wiki"]);
        assert!(open_object(&mut s, "fixture-main", &target, ""));
        assert!(s.connector_widgets.pull.take().is_some());
        s.developer = true;
        s.islands.retain(|i| i["kind"] != "team-github");
        assert!(!open_object(&mut s, "fixture-main", &target, ""));
        assert!(s.connector_widgets.pull.is_none());
    }

    #[test]
    fn reply_card_mail_reads_the_known_folder_even_if_the_list_is_on_another_page() {
        use crate::mail_operations::MailAction;
        let mut s = State::default();
        crate::fixtures::mail_letter(&mut s);
        s.backend_session = s.mail.session;
        let b = s.mail.boxes.get_mut("fixture-mail").unwrap();
        b.status.as_mut().unwrap().bots = Some(vec!["fixture-main".into()]);
        let mut p = json!({"action":"mail","mailbox":"fixture-mail","address":"hello@example.com","folder":"Unknown","id":"321"});
        assert!(!open_object(&mut s, "fixture-main", &p, ""));
        p["folder"] = json!("Archive");
        p.as_object_mut().unwrap().remove("address");
        assert!(!open_object(&mut s, "fixture-main", &p, ""));
        p["address"] = json!("other@example.invalid");
        assert!(!open_object(&mut s, "fixture-main", &p, ""));
        p["address"] = json!("hello@example.com");
        assert!(open_object(&mut s, "fixture-main", &p, ""));
        assert!(matches!(s.mail.actions.back(),
            Some(MailAction::Letter { scope, id, card: Some(card), .. })
                if scope.folder == "Archive" && id == "321" && card.owner == "fixture-main"
        ));
        assert!(s.mail.boxes["fixture-mail"].letter.is_none());
        assert!(s.mail.drafts.is_empty());
    }

    #[test]
    fn reply_card_mail_keeps_scope_recipients_and_an_existing_draft() {
        let mut s = State::default();
        crate::fixtures::mail_letter(&mut s);
        s.backend_session = s.mail.session;
        let b = s.mail.boxes.get_mut("fixture-mail").unwrap();
        let uid = b.letter.as_ref().unwrap().id.clone();
        let mut target = json!({"action":"reply","mailbox":"fixture-mail","address":"hello@example.com","folder":b.folder,"id":uid,"to":"ignored@example.net"});
        assert!(!open_object(&mut s, "fixture-main", &target, "Body"));
        s.mail
            .boxes
            .get_mut("fixture-mail")
            .unwrap()
            .status
            .as_mut()
            .unwrap()
            .bots = Some(vec!["fixture-main".into()]);
        assert!(!open_object(&mut s, "fixture-work", &target, "Body"));
        target["id"] = json!("another");
        assert!(!open_object(&mut s, "fixture-main", &target, "Body"));
        target["id"] = json!(uid);
        assert!(open_object(&mut s, "fixture-main", &target, "Review me"));
        assert!(!open_object(&mut s, "fixture-main", &target, "Overwrite"));
        let d = s.mail.compose().unwrap();
        assert_eq!(d.text.text, "Review me");
        assert_ne!(d.to.text, "ignored@example.net");
        assert_eq!(d.reply_to.as_deref(), Some(uid.as_str()));
        s.backend_session = None;
        target["action"] = json!("mail");
        assert!(!open_object(&mut s, "fixture-main", &target, ""));
    }

    #[test]
    fn reply_card_live_widget_reuses_the_granted_program_and_owner() {
        let mut s = State::default();
        crate::fixtures::chat(&mut s);
        let root = json!({"t":"card","p":{"live":"cost"},"c":["Original"]});
        s.islands
            .push(json!({"id":"cost","bot_id":"fixture-work","version":"v1"}));
        assert!(live_id(&s, &root, "fixture-main").is_none());
        assert!(!linked(&s, "cost", "fixture-main"));
        s.selected = Some("fixture-work".into());
        assert_eq!(live_id(&s, &root, "fixture-work"), Some("cost"));
        assert!(linked(&s, "cost", "fixture-work"));
        assert!(s.replies.pins.is_empty());
        s.islands.clear();
        assert!(!linked(&s, "cost", "fixture-work"));
    }
}
