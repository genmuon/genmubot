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
    let (title, detail, buttons): (String, Option<String>, Vec<(String, ButtonVariant, Reply)>) =
        match value["state"].as_str()? {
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
                vec![(tr("关闭"), ButtonVariant::Submit, Reply::Close)],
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
    let mut words = col().grow(1.0).min_w(0.0).gap(2.0).child(
        text(title)
            .role("heading")
            .font(font(k, 13.0, 500.0).lh(line(k, 20.0)))
            .color(k.c.text_base)
            .wrap_anywhere(),
    );
    if let Some(detail) = detail {
        words = words.child(
            text(detail)
                .font(font(k, 12.0, 400.0).lh(line(k, 18.0)))
                .color(k.c.text_muted)
                .selectable(true)
                .wrap_anywhere(),
        );
    }
    let actions = row().gap(8.0).children(buttons.into_iter().enumerate().map(
        |(i, (label, variant, reply))| {
            crate::theme::Button::new(label)
                .variant(variant)
                .control_size(ControlSize::Regular)
                .on_press(move |s: &mut State| match reply {
                    Reply::Answer(import) => s.dispatch(Action::OldData(import)),
                    Reply::Close => {
                        s.panel_cache.remove(PATH);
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
            .child(row().w_full().child(rune::el().grow(1.0)).child(actions)),
    )
}

#[derive(Clone, Copy)]
enum Reply {
    Answer(bool),
    Close,
}
