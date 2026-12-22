//! Persona and memory are edited in Space (docs/space.md): one row each that opens it there,
//! and Personality, a few lines the server keeps at the end of the persona
//! (`server/src/personality.rs`).
use super::*;

const PERSONALITIES: [(&str, &str); 6] = [
    ("plain", "通俗易懂"),
    ("brief", "干练简洁"),
    ("expert", "技术直给"),
    ("patient", "温和耐心"),
    ("lively", "活泼幽默"),
    ("careful", "严谨审慎"),
];

pub(super) fn view(s: &State, k: &Kit, bot: &Value) -> El {
    let id = bot["id"].as_str().unwrap_or_default();
    let notes: &[(&str, &str)] = &[("人格", "persona"), ("记忆", "memory")];
    let mut items: Vec<El> = notes
        .iter()
        .map(|(title, part)| {
            let path = format!("bots/{id}/{part}");
            line(title, k).child(
                button(
                    k,
                    format!("bot-note-{part}-open"),
                    tr("打开"),
                    !s.ready,
                    move |s| crate::view::space::reveal(s, &path),
                )
                .label(genmubot_client_core::i18n::t("打开 {0}", &[&tr(title)])),
            )
        })
        .collect();
    if let Some(choice) = personality(s, k, bot, None) {
        items.insert(1, choice);
    }
    let sheet = col().w_full().gap(12.0).child(rows(k, items));
    let path = crate::view::market::sheet::bot_skills_path(id);
    let skills = if let Some(error) = error(s, &path, k) {
        col().gap(6.).child(error).child(
            button(
                k,
                "bot-skills-retry",
                tr("重试"),
                !s.ready || s.busy,
                |s| select_tab(s, Tab::Memory),
            )
            .self_start(),
        )
    } else {
        crate::view::market::sheet::bot_skills(s, k, bot, &path)
    };
    sheet.child(skills)
}

pub(super) fn layers(s: &State, k: &Kit, bot: &Value) -> Vec<El> {
    if !s.edits.contains_key(crate::view::SELECT_OPEN) {
        return Vec::new();
    }
    let mut layer = Vec::new();
    let _ = personality(s, k, bot, Some(&mut layer));
    layer
}

/// Only where the server says which one the persona has: one whose persona the owner may change.
fn personality(s: &State, k: &Kit, bot: &Value, layer: Option<&mut Vec<El>>) -> Option<El> {
    let current = bot.get("personality")?.as_str();
    let current = PERSONALITIES
        .iter()
        .position(|(id, _)| Some(*id) == current)
        .map_or(0, |index| index + 1);
    let options = std::iter::once("不设定")
        .chain(PERSONALITIES.iter().map(|(_, label)| *label))
        .map(tr)
        .collect();
    let target = bot["id"].as_str().unwrap_or_default().to_owned();
    let field = super::super::select_sm(
        s,
        k,
        "bot-personality",
        &tr("性格"),
        options,
        current,
        locked(s),
        move |s, index| {
            if index != current {
                queue(
                    s,
                    BotAction::SetPersonality {
                        bot: target.clone(),
                        personality: index.checked_sub(1).map(|at| PERSONALITIES[at].0),
                    },
                );
            }
        },
        layer,
    );
    Some(line("性格", k).child(el().max_w(168.0).min_w(0.0).child(field)))
}
