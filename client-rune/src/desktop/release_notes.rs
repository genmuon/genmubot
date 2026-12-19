//! What's new: what changed, shown once after the app updated itself, until the user closes it.
//! The lines live in `client-rune/release-notes.json`; `scripts/bump.py patch` renames its
//! `next` entry to the new version.
use super::updater::version_parts;
use serde_json::Value;
use std::{fs, path::Path};

use crate::view::{Release, release_history};
/// In the update folder: the last version whose notes were shown.
const SEEN: &str = "notes-seen";

/// The notes this app has not shown yet, now counted as shown: a later start (the sign-in screen
/// comes first) does not bring them back. A fresh install (no update folder) starts as seen.
pub(super) fn unseen(updates: &Path, current: &str) -> Option<(String, Vec<Value>)> {
    let now = version_parts(current)?;
    let marker = updates.join(SEEN);
    let seen = match fs::read_to_string(&marker) {
        Ok(text) => version_parts(text.trim()),
        Err(_) if !updates.is_dir() => {
            let _ = fs::create_dir_all(updates).and_then(|_| fs::write(&marker, current));
            return None;
        }
        Err(_) => None,
    };
    if seen.is_some_and(|seen| seen >= now) {
        return None;
    }
    let lines = lines(release_history(), seen, now);
    let _ = fs::write(&marker, current);
    (!lines.is_empty()).then(|| (current.to_owned(), lines))
}

/// Lines of every version after `seen` up to `now`, newest first. With no record of what was
/// seen (the first build that has notes), only `now`'s.
fn lines(history: &[Release], seen: Option<[u16; 3]>, now: [u16; 3]) -> Vec<Value> {
    history
        .iter()
        .filter_map(|(version, _, lines)| {
            let version = version_parts(version)?;
            (version <= now && seen.map_or(version == now, |last| version > last)).then_some(lines)
        })
        .flatten()
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_line_is_written_in_every_language() {
        let Value::Object(all) =
            serde_json::from_str(&genmubot_client_core::packed!("release-notes.json")).unwrap()
        else {
            panic!("release-notes.json is an object");
        };
        let dates = all
            .get("dates")
            .and_then(Value::as_object)
            .expect("release-notes.json has dates object");
        let summaries = all
            .get("summaries")
            .and_then(Value::as_object)
            .expect("release-notes.json has summaries object");
        for (version, day) in dates {
            assert!(version_parts(version).is_some(), "dates {version}");
            assert!(day.as_str().is_some_and(|day| day.len() == 10), "{version}");
            assert!(
                summaries.contains_key(version),
                "missing release summary for {version}"
            );
        }
        for (version, summary) in summaries {
            assert!(
                version == "next" || version_parts(version).is_some(),
                "summaries {version}"
            );
            let map = summary
                .as_object()
                .unwrap_or_else(|| panic!("summaries.{version} must be an object"));
            for (language, _) in genmubot_client_core::i18n::LANGUAGES {
                let words = map
                    .get(language)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or_default();
                assert!(!words.is_empty(), "summaries.{version} {language}");
                assert!(
                    words.chars().count() <= 140 && !words.ends_with('.') && !words.ends_with('。'),
                    "summaries.{version} {language} must be a concise headline without trailing period: {words}"
                );
            }
        }
        // The card lists every skipped version: a line copied into a later one shows twice.
        let mut said = std::collections::HashSet::new();
        for (version, lines) in &all {
            if version == "dates" || version == "summaries" {
                continue;
            }
            assert!(
                version == "next" || version_parts(version).is_some(),
                "{version}"
            );
            for line in lines.as_array().unwrap() {
                let kind = line.get("kind").and_then(Value::as_str);
                assert!(
                    matches!(kind, Some("notice" | "feature" | "improvement" | "fix")),
                    "{version} invalid kind {kind:?}"
                );
                assert!(
                    said.insert(line["zh"].to_string()),
                    "{version} repeats {line}"
                );
                for (language, _) in genmubot_client_core::i18n::LANGUAGES {
                    let words = line[language].as_str().map(str::trim).unwrap_or_default();
                    assert!(!words.is_empty(), "{version} {language}");
                    assert!(
                        crate::view::release_lead_end(words).is_some(),
                        "{version} {language} missing formal 'Short title: detail' lead: {words}"
                    );
                }
            }
        }
    }

    #[test]
    fn skipped_versions_are_caught_up_newest_first_and_fresh_installs_see_nothing() {
        let text = r#"{"next":[{"zh":"n"}],"0.6.9":[{"zh":"9"}],"0.6.10":[{"zh":"10"}],"0.6.8":[{"zh":"8"}],"0.6.11":[{"zh":"11"}]}"#;
        let history = crate::view::parse_releases(text);
        let zh = |lines: Vec<Value>| {
            lines
                .iter()
                .map(|l| l["zh"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            zh(lines(&history, Some([0, 6, 8]), [0, 6, 10])),
            ["10", "9"]
        );
        assert_eq!(zh(lines(&history, None, [0, 6, 10])), ["10"]);
        assert!(lines(&history, Some([0, 6, 10]), [0, 6, 10]).is_empty());

        let root = tempfile::tempdir().unwrap();
        let updates = root.path().join("updates");
        assert!(unseen(&updates, "0.9.0").is_none());
        assert_eq!(fs::read_to_string(updates.join(SEEN)).unwrap(), "0.9.0");
        assert!(unseen(&updates, "0.9.0").is_none());

        // Updated: shown once, whether or not it is closed; the next start shows nothing.
        fs::write(updates.join(SEEN), "0.9.9").unwrap();
        let (version, shown) = unseen(&updates, "1.0.0").unwrap();
        assert_eq!(version, "1.0.0");
        assert!(!shown.is_empty());
        assert_eq!(fs::read_to_string(updates.join(SEEN)).unwrap(), "1.0.0");
        assert!(unseen(&updates, "1.0.0").is_none());
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]

        /// `lines()` returns strictly the versions in `(seen, now]` (or
        /// `== now` when `seen` is `None`), never returns future versions (`> now`) or `"next"`,
        /// and calling `unseen()` a second time at the same version always returns `None`.
        #[test]
        fn release_notes_lines_respect_version_bounds_and_unseen_is_idempotent(
            seen_patch in 0u16..10,
            now_patch in 0u16..10,
            has_seen in proptest::prelude::any::<bool>(),
        ) {
            let mut map = serde_json::Map::new();
            map.insert("next".into(), serde_json::json!([{"zh": "next"}]));
            for p in 0u16..10 {
                map.insert(format!("0.6.{p}"), serde_json::json!([{"zh": format!("p{p}")}]));
            }
            let history = crate::view::parse_releases(&serde_json::Value::Object(map).to_string());
            let seen = has_seen.then_some([0, 6, seen_patch]);
            let now = [0, 6, now_patch];
            let got = lines(&history, seen, now);
            let zh: Vec<&str> = got.iter().filter_map(|v| v["zh"].as_str()).collect();
            let expected: Vec<String> = (0u16..10)
                .rev()
                .filter(|&p| {
                    p <= now_patch && seen.map_or(p == now_patch, |s| p > s[2])
                })
                .map(|p| format!("p{p}"))
                .collect();
            let expected_refs: Vec<&str> = expected.iter().map(String::as_str).collect();
            proptest::prop_assert_eq!(zh, expected_refs);

            // Real unseen() on disk is always idempotent on the second call.
            let root = tempfile::tempdir().unwrap();
            let updates = root.path().join("updates");
            fs::create_dir_all(&updates).unwrap();
            fs::write(updates.join(SEEN), "0.9.9").unwrap();
            let _ = unseen(&updates, "1.0.0");
            proptest::prop_assert!(unseen(&updates, "1.0.0").is_none());
        }
    }
}
