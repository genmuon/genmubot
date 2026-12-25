//! A computer that used to be the primary offers, once, what it kept that the primary lacks
//! (`server/src/old_primary.rs`), in the update notice's place.
use super::{font, line, tr};
use crate::model::{Action, State};
use genmubot_client_core::i18n::t;
use rune::{El, col, row, text};
use rune_kit::{ButtonVariant, ControlSize, Kit};

pub(crate) const PATH: &str = "/desktop-setup/old-data";

/// Asked once the Bots are in, on a personal computer.
pub(crate) fn asks(s: &State) -> bool {
    super::panels::storage::personal_desktop(s) && s.hooks.policy().primary_server_path.is_some()
}

pub(crate) fn working(value: &serde_json::Value) -> bool {
    value["state"] == "working"
}

pub(super) fn card(s: &State, k: &Kit, width: f32) -> Option<El> {
    let value = s.panel_cache.get(PATH)?;
    let count = |key: &str| value[key].as_u64().unwrap_or(0).to_string();
    let state_name = value["state"].as_str()?;
    let working = state_name == "working";
    let (title, detail, buttons): (String, Option<String>, Vec<(String, ButtonVariant, Reply)>) =
        match state_name {
            "offer" => (
                t(
                    "这台电脑以前做主服务器时的 {0} 个 Bot、{1} 段对话不在现在的主服务器上，要导入吗？",
                    &[&count("bots"), &count("conversations")],
                ),
                Some(tr(
                    "只补上没有的，现在主服务器上的不会改。定时任务、频道和登录不会带过去。",
                )),
                vec![
                    (tr("不用了"), ButtonVariant::Ghost, Reply::Answer(false)),
                    (tr("导入"), ButtonVariant::Submit, Reply::Answer(true)),
                ],
            ),
            "working" => (tr("正在导入以前的对话…"), None, Vec::new()),
            "done" => (
                t(
                    "已导入 {0} 个 Bot、{1} 段对话",
                    &[&count("bots"), &count("conversations")],
                ),
                None,
                Vec::new(),
            ),
            "failed" => (
                tr("导入以前的对话没有完成"),
                value["error"].as_str().map(tr),
                vec![
                    (tr("不用了"), ButtonVariant::Ghost, Reply::Answer(false)),
                    (tr("重试"), ButtonVariant::Submit, Reply::Answer(true)),
                ],
            ),
            _ => return None,
        };
    let title_el = text(title)
        .role("heading")
        .font(font(k, 13.0, 500.0).lh(line(k, 20.0)))
        .color(k.c.text_base)
        .wrap_anywhere();
    let done = state_name == "done";
    let disabled = s.busy || !s.ready;
    let heading = if working {
        row()
            .key("old-data-working")
            .w_full()
            .gap(6.0)
            .center_y()
            .child(super::parts::spinner(k, 14.0))
            .child(title_el.grow(1.0).min_w(0.0))
    } else if done {
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(title_el.grow(1.0).min_w(0.0))
            .child(super::icon_button_off(
                "old-data-0",
                tr("关闭"),
                &super::icons::X,
                28.0,
                k,
                disabled,
                |s| {
                    if !s.busy && s.ready {
                        s.panel_cache.remove(PATH);
                    }
                },
            ))
    } else {
        title_el
    };
    let mut words = col().grow(1.0).min_w(0.0).gap(2.0).child(heading);
    if let Some(detail) = detail {
        words = words.child(
            text(detail)
                .font(font(k, 12.0, 400.0).lh(line(k, 18.0)))
                .color(k.c.text_muted)
                .selectable(true)
                .wrap_anywhere(),
        );
    }
    let has_buttons = !buttons.is_empty();
    let actions = row().gap(8.0).children(buttons.into_iter().enumerate().map(
        |(i, (label, variant, reply))| {
            crate::theme::Button::new(label)
                .variant(variant)
                .control_size(ControlSize::Regular)
                .disabled(disabled)
                .on_press(move |s: &mut State| match reply {
                    Reply::Answer(import) => {
                        if !s.busy && s.ready {
                            s.dispatch(Action::OldData(import));
                        }
                    }
                })
                .build_beside_chat(s, k)
                .key(format!("old-data-{i}"))
        },
    ));
    Some(
        col()
            .key("old-data")
            .role("status")
            .w(width)
            .padding(12.0)
            .gap(10.0)
            .child(words)
            .children(has_buttons.then(|| {
                row()
                    .key("old-data-footer")
                    .w_full()
                    .child(rune::el().grow(1.0))
                    .child(actions)
            })),
    )
}

#[derive(Clone, Copy)]
enum Reply {
    Answer(bool),
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};
    use serde_json::json;

    #[test]
    fn old_data_card_disables_when_offline_or_busy_and_omits_empty_working_footer() {
        let mut s = State {
            ready: false,
            busy: false,
            ..State::default()
        };
        s.panel_cache.insert(
            PATH.into(),
            json!({"state": "offer", "bots": 1, "conversations": 2}),
        );
        let mut rt = Runtime::new(
            s,
            |s, _| card(s, &crate::theme::kit(false), 360.0).unwrap_or_else(rune::el),
            (400.0, 240.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("old-data-1") && e.disabled)
        );
        rt.update(|s, _| {
            s.ready = true;
            s.busy = true;
        });
        rt.frame(0.0);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("old-data-1") && e.disabled)
        );
        rt.update(|s, _| {
            s.busy = false;
            s.panel_cache
                .insert(PATH.into(), json!({"state": "working"}));
        });
        rt.frame(0.0);
        assert!(rt.find("old-data-working").is_some());
        assert!(rt.find("old-data-footer").is_none());
    }
}
