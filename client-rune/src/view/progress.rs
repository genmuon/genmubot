//! The playful line beside a working Bot's dots: what it is "doing", picked by its hat, or by
//! the connector it is calling. The lines live in `assets/progress-lines.json`, with each line keyed by its language.
use serde_json::Value;
use std::{collections::HashMap, sync::Mutex};

struct ActiveLines {
    language: &'static str,
    lists: HashMap<String, Vec<String>>,
}

static ACTIVE: Mutex<Option<ActiveLines>> = Mutex::new(None);

fn load_language(language: &'static str) -> ActiveLines {
    let raw: HashMap<String, Vec<HashMap<String, String>>> =
        serde_json::from_str(&genmubot_client_core::packed!("progress-lines.json"))
            .expect("progress lines");
    let lists = raw
        .into_iter()
        .map(|(name, rows)| {
            let lines = rows
                .into_iter()
                .map(|mut row| {
                    row.remove(language)
                        .or_else(|| row.remove("en"))
                        .unwrap_or_default()
                })
                .collect();
            (name, lines)
        })
        .collect();
    ActiveLines { language, lists }
}

/// Which list a Bot's lines come from: an emoji face, the classic robot and any hat without
/// its own list use the default lines.
fn list_for<'a>(
    lists: &HashMap<String, Vec<String>>,
    who: Option<&'a Value>,
    kind: &'a str,
) -> &'a str {
    if lists.contains_key(kind) && kind.chars().all(|c| c.is_ascii_lowercase()) {
        return kind; // A connector: github, notion, gmail, calendar.
    }
    let emoji = who.and_then(|b| b["avatar_emoji"].as_str()).unwrap_or("");
    let shape = who.and_then(|b| b["avatar_shape"].as_str()).unwrap_or("");
    if (emoji.is_empty() || emoji == "🤖")
        && shape.starts_with("shape_")
        && lists.contains_key(shape)
    {
        shape
    } else {
        "default"
    }
}

/// The line for `step` (`kind:turn`, from presentation::running_step); with no tool running
/// (`step` empty) the Bot is thinking, and says its hat's line for turn 0. One task keeps its
/// line until the kind changes; the next kind gets the next line, so two in a row never repeat.
pub(crate) fn line(who: Option<&Value>, task: &str, step: &str) -> String {
    let (kind, turn) = step.rsplit_once(':').unwrap_or(("", "0"));
    let turn: usize = turn.parse().unwrap_or(0);
    let language = genmubot_client_core::i18n::current();
    let mut slot = ACTIVE.lock().unwrap();
    if slot
        .as_ref()
        .is_none_or(|active| active.language != language)
    {
        *slot = Some(load_language(language));
    }
    let lists = &slot.as_ref().expect("active progress lines").lists;
    let list = &lists[list_for(lists, who, kind)];
    let seed = task
        .bytes()
        .fold(0usize, |h, b| h.wrapping_mul(31).wrapping_add(b as usize));
    list[seed.wrapping_add(turn) % list.len()].clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn lines() -> HashMap<String, Vec<HashMap<String, String>>> {
        serde_json::from_str(&genmubot_client_core::packed!("progress-lines.json"))
            .expect("progress lines")
    }

    #[test]
    fn every_hat_and_connector_has_its_lines_in_every_language() {
        let mut lists = vec![
            "default", "github", "notion", "gmail", "calendar", "shape_13",
        ];
        lists.extend(
            crate::view::bot_avatar::SHAPES
                .iter()
                .chain(crate::view::bot_avatar::HIDDEN)
                .map(|(shape, _)| *shape)
                .filter(|shape| *shape != "shape_05"),
        );
        let all = lines();
        for name in &lists {
            let list = all
                .get(*name)
                .unwrap_or_else(|| panic!("{name} has no lines"));
            let least = if name.starts_with("shape_") || *name == "default" {
                8
            } else {
                3
            };
            assert!(list.len() >= least, "{name} has {} lines", list.len());
            let mut seen = std::collections::HashSet::new();
            for row in list {
                for (lang, _) in genmubot_client_core::i18n::LANGUAGES {
                    let text = row
                        .get(lang)
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| panic!("{name}: missing {lang}"));
                    assert!(
                        seen.insert((lang, text)),
                        "{name}: duplicate {lang} line {text}"
                    );
                }
                assert!(row["en"].len() <= 34, "{name}: {}", row["en"]);
            }
        }
        assert_eq!(all.len(), lists.len(), "a list nobody uses");
    }

    #[test]
    fn lines_follow_the_hat_or_the_connector_and_change_with_the_kind() {
        let in_list = |name: &str, said: &str| {
            lines()[name]
                .iter()
                .any(|row| row.values().any(|line| line == said))
        };
        let wizard = json!({"avatar_shape":"shape_02","avatar_emoji":"🤖"});
        let said = line(Some(&wizard), "t", "command:1");
        assert!(in_list("shape_02", &said), "{said}");
        assert_eq!(line(Some(&wizard), "t", "command:1"), said);
        assert_ne!(line(Some(&wizard), "t", "read:2"), said);
        let github = line(Some(&wizard), "t", "github:3");
        assert!(in_list("github", &github), "{github}");
        for face in [
            json!({"avatar_shape":"shape_02","avatar_emoji":"🦊"}),
            json!({"avatar_shape":"shape_05"}),
            json!({}),
        ] {
            let said = line(Some(&face), "t", "edit:1");
            assert!(in_list("default", &said), "{face}: {said}");
        }
        let cat = line(Some(&json!({"avatar_shape":"shape_13"})), "t", "tool:1");
        assert!(in_list("shape_13", &cat), "{cat}");
        // Thinking, with no tool running: still the hat's line, not the one the first tool gets.
        let thinking = line(Some(&wizard), "t", "");
        assert!(in_list("shape_02", &thinking), "{thinking}");
        assert_ne!(thinking, said);
    }

    #[test]
    fn active_progress_cache_keeps_only_the_requested_language() {
        let en = load_language("en");
        let ja = load_language("ja");
        assert_eq!(en.language, "en");
        assert_eq!(ja.language, "ja");
        assert_ne!(en.lists["default"][0], ja.lists["default"][0]);
    }
}
