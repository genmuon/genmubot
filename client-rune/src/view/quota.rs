//! The free plan's limits: sleeping Bots and groups, frozen
//! widgets, the one-time keep choice, and every locked action leading to the account page.
use super::*;
use rune_kit::ButtonVariant;
use serde_json::json;

pub(crate) const KEEP: &str = "quota-keep";

#[derive(Default)]
pub(crate) struct QuotaState {
    /// The bots and groups ticked in the keep dialog.
    chosen: Vec<String>,
    /// The keep dialog opens by itself once per session.
    prompted: bool,
}

fn entitlements(s: &State) -> &Value {
    // A team workbench has no plan: nothing sleeps, freezes or asks to be kept.
    static TEAM: std::sync::LazyLock<Value> =
        std::sync::LazyLock::new(|| json!({"unlimited": true}));
    if s.team().is_some() {
        return &TEAM;
    }
    &s.boot["entitlements"]
}

fn listed(s: &State, key: &str, id: &str) -> bool {
    entitlements(s)[key]
        .as_array()
        .is_some_and(|ids| ids.iter().any(|item| item == id))
}

/// Whether the signed-in account keeps this look, such as one a redeem code gave it.
pub fn owns(s: &State, item: &str) -> bool {
    listed(s, "items", item)
}

/// The appearance plan opens the colour picker. A team seat has it: the company pays.
pub fn appearance(s: &State) -> Option<bool> {
    if s.team().is_some() {
        return Some(true);
    }
    s.hooks.session().account_appearance_unlocked(s)
}

pub(crate) fn sleeping(_s: &State, _id: &str) -> bool {
    false
}

pub(crate) fn frozen(_s: &State, _id: &str) -> bool {
    false
}

/// Personal workbenches have no local Bot, group, or widget quantity limits.
pub(crate) fn at_limit(_s: &State, _kind: &str) -> bool {
    false
}

pub(crate) fn can_choose(_s: &State) -> bool {
    false
}

/// What a 402 reply reads as: the account page opens instead of an error line.
pub(crate) fn upgrade_message() -> String {
    tr("已达到当前套餐的使用限制。")
}

/// Phones show no upgrade buttons until Apple's in-app purchase is built.
pub const PHONE: bool = cfg!(any(target_os = "ios", target_os = "android"));

pub(crate) fn open_upgrade(s: &mut State) {
    let hooks = std::sync::Arc::clone(&s.hooks);
    hooks.decorators().open_upgrade(s);
}

/// After each bootstrap: a host that may still choose is asked once.
pub(crate) fn prompt(s: &mut State) {
    if !can_choose(s) {
        s.quota.prompted = false;
        if s.panel.as_deref() == Some(KEEP) && !s.busy {
            s.panel = None;
        }
    } else if !s.quota.prompted && s.panel.is_none() {
        open_keep(s);
    }
}

fn custom(bot: &Value) -> bool {
    !bot["members"].is_array() && bot["quota_builtin"] != true && bot["special"].is_null()
}

/// (entitlement key, heading, which bots it counts).
type Kind = (&'static str, &'static str, fn(&Value) -> bool);

fn kinds() -> [Kind; 2] {
    [
        ("bots", "自建 Bot", custom),
        ("groups", "群聊", |bot| bot["members"].is_array()),
    ]
}

fn limit(s: &State, kind: &str) -> usize {
    entitlements(s)["limits"][kind].as_u64().unwrap_or(0) as usize
}

pub(super) fn open_keep(s: &mut State) {
    s.quota.prompted = true;
    let mut chosen = Vec::new();
    for (kind, _, belongs) in kinds() {
        chosen.extend(
            s.bots
                .iter()
                .filter(|bot| belongs(bot))
                .filter_map(|bot| bot["id"].as_str())
                .filter(|id| !sleeping(s, id))
                .take(limit(s, kind))
                .map(str::to_owned),
        );
    }
    s.quota.chosen = chosen;
    s.error = None;
    s.panel = Some(KEEP.into());
}

fn selection(s: &State) -> Option<Value> {
    let mut body = serde_json::Map::new();
    for (kind, _, belongs) in kinds() {
        let all: Vec<&str> = s
            .bots
            .iter()
            .filter(|bot| belongs(bot))
            .filter_map(|bot| bot["id"].as_str())
            .collect();
        let ids: Vec<&str> = all
            .iter()
            .copied()
            .filter(|id| s.quota.chosen.iter().any(|chosen| chosen == id))
            .collect();
        if ids.len() != all.len().min(limit(s, kind)) {
            return None;
        }
        body.insert(kind.into(), json!(ids));
    }
    Some(Value::Object(body))
}

fn keep(s: &mut State) {
    if s.ready
        && !s.busy
        && let Some(body) = selection(s)
    {
        s.dispatch(Action::KeepEntitlements(body));
    }
}

pub(super) fn keep_panel(s: &State, k: &Kit) -> El {
    let mut fields = col().gap(8.0).child(
        text(format!(
            "{} {}",
            tr("只有一次调整机会。"),
            tr("其余 Bot 和群聊将进入沉睡。")
        ))
        .font(font(k, 13.0, 400.0))
        .color(k.c.text_muted)
        .wrap_anywhere(),
    );
    for (kind, title, belongs) in kinds() {
        let most = limit(s, kind);
        let members: Vec<&Value> = s.bots.iter().filter(|bot| belongs(bot)).collect();
        let ticked = members
            .iter()
            .filter(|bot| s.quota.chosen.iter().any(|id| bot["id"] == id.as_str()))
            .count();
        fields = fields.child(
            text(format!("{} · {ticked}/{most}", tr(title)))
                .font(font(k, 13.0, 500.0))
                .color(k.c.text_base),
        );
        for bot in members {
            let Some(id) = bot["id"].as_str() else {
                continue;
            };
            let checked = s.quota.chosen.iter().any(|chosen| chosen == id);
            let name = bot["name"].as_str().unwrap_or("Bot");
            let member = id.to_owned();
            fields = fields.child(
                row()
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
                    .child(
                        button_off(
                            format!("quota-keep-{id}"),
                            String::new(),
                            k,
                            s.busy || (!checked && ticked >= most),
                            move |s| {
                                if let Some(at) = s.quota.chosen.iter().position(|id| *id == member)
                                {
                                    s.quota.chosen.remove(at);
                                } else {
                                    s.quota.chosen.push(member.clone());
                                }
                            },
                        )
                        .child(check_mark(k, checked))
                        .role("checkbox")
                        .checked(checked)
                        .label(genmubot_client_core::i18n::t("选中 {0}", &[name])),
                    ),
            );
        }
    }
    if let Some(error) = &s.error {
        fields = fields.child(super::notice::danger(k, error));
    }
    col()
        .key("quota-keep-dialog")
        .h_full()
        .min_h(0.0)
        .padding(16.0)
        .gap(10.0)
        .child(
            text(tr("选择保留的 Bot 和群聊"))
                .font(crate::theme::title_font(s, k))
                .color(k.c.text_base),
        )
        .child(super::parts::scrollbar(
            k,
            col()
                .grow(1.0)
                .min_h(0.0)
                .scroll(rune::ScrollSpec {
                    stick_bottom: false,
                })
                .child(fields),
        ))
        .child(
            row()
                .gap(8.0)
                .justify_end()
                .child(button_off(
                    "quota-keep-cancel",
                    tr("取消"),
                    k,
                    s.busy,
                    |s| {
                        s.panel = None;
                        s.error = None;
                    },
                ))
                .child(
                    crate::theme::Button::new(tr("确认保留"))
                        .variant(ButtonVariant::Submit)
                        .disabled(!s.ready || s.busy || selection(s).is_none())
                        .on_press(keep)
                        .build(k)
                        .key("quota-keep-save"),
                ),
        )
}

/// A frozen widget's page: it can still be moved, minimized and deleted, nothing else.
pub(super) fn frozen_body(k: &Kit) -> El {
    col()
        .key("island-frozen")
        .grow(1.0)
        .w_full()
        .gap(8.0)
        .center()
        .px(12.0)
        .child(
            rune::icon(&icons::SNOWFLAKE, 24.0)
                .color(k.c.text_base)
                .a11y_hidden(),
        )
        .child(
            text(tr("挂件已冰封"))
                .font(font(k, 15.0, 600.0))
                .color(k.c.text_base)
                .wrap()
                .align(rune::Align::Center),
        )
        .child(
            text(tr("升级后可恢复这个挂件。"))
                .font(font(k, 13.0, 400.0))
                .color(k.c.text_muted)
                .wrap()
                .align(rune::Align::Center),
        )
        .children((!PHONE).then(|| button("island-upgrade", tr("升级套餐"), k, open_upgrade)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        let mut s = State {
            ready: true,
            fixture: true,
            ..State::default()
        };
        s.boot = json!({"entitlements":{
            "unlimited":false,"can_choose":true,
            "limits":{"bots":1,"groups":1,"islands":1},
            "counts":{"bots":2,"groups":1,"islands":1},
            "sleeping_bots":["b2"],"sleeping_groups":[],"frozen_islands":["w1"]}});
        s.bots = vec![
            json!({"id":"main","name":"Main","main":true,"quota_builtin":true}),
            json!({"id":"b1","name":"One"}),
            json!({"id":"b2","name":"Two"}),
            json!({"id":"r1","name":"Room","members":["b1","b2"]}),
        ];
        s
    }

    #[test]
    fn personal_workbench_never_sleeps_freezes_or_caps_items() {
        let mut s = state();
        assert!(!sleeping(&s, "b2") && !sleeping(&s, "b1"));
        assert!(!frozen(&s, "w1") && !frozen(&s, "w2"));
        assert!(!at_limit(&s, "bots") && !at_limit(&s, "groups") && !at_limit(&s, "islands"));
        prompt(&mut s);
        assert!(s.panel.is_none());
        // Owned supporter / appearance items remain readable from bootstrap entitlements.
        s.boot["entitlements"]["items"] = json!(["plan:appearance", "theme:wisteria"]);
        assert!(owns(&s, "plan:appearance"));
        assert!(owns(&s, "theme:wisteria"));
        assert!(!owns(&s, "theme:unknown"));
    }
}
