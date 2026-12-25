//! Every phone page in every language: words stay whole, inside their box and on the screen.

use crate::{fixtures, model::State};
use genmubot_client_core::i18n::{LANGUAGES, set_language};
use rune::{Env, Runtime};
use std::collections::BTreeSet;

type Scene = (String, Box<dyn Fn(&mut State) + Sync>);

/// Where the checks do not hold, by the nearest key.
const EXEMPT: &[&str] = &[
    // Desktop only: a phone never draws these.
    "onboarding-local",
    "onboarding-replace",
    "update-",
    "desktop-update-",
    "startup-update",
    // Lies over the page, or over its neighbour, on purpose.
    "grid-menu",
    "usage-today-avatar-",
    // One line that scrolls sideways under the caret.
    "input",
    "sheet-bar",
    // The way back gives its name up to the page's title.
    "space-back-name",
    // Sample data that happens to be in the dictionaries.
    "glance-row-fixture-",
    "composer-reply-open",
];

/// The dictionaries' phrases in one language, cut at their `{0}` slots.
fn phrases(lang: &str) -> Vec<Vec<String>> {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/..");
    let mut out = Vec::new();
    for dir in ["shared/locales", "client-core/src/i18n"] {
        let Ok(text) = std::fs::read_to_string(format!("{root}/{dir}/{lang}.json")) else {
            continue;
        };
        let file: serde_json::Value = serde_json::from_str(&text).unwrap();
        let mut words = Vec::new();
        let mut maps = vec![&file];
        while let Some(map) = maps.pop() {
            for (key, value) in map.as_object().into_iter().flatten() {
                if value.is_object() {
                    maps.push(value);
                } else {
                    words.push((key.clone(), value));
                }
            }
        }
        for (key, value) in words {
            for text in [value.as_str().unwrap_or_default(), &key] {
                let mut parts = vec![String::new()];
                let mut rest = text;
                while let Some(at) = rest.find('{') {
                    let Some(end) = rest[at..].find('}') else {
                        break;
                    };
                    parts.last_mut().unwrap().push_str(&rest[..at]);
                    parts.push(String::new());
                    rest = &rest[at + end + 1..];
                }
                parts.last_mut().unwrap().push_str(rest);
                if parts
                    .iter()
                    .map(|p| p.trim().chars().count())
                    .sum::<usize>()
                    > 1
                {
                    out.push(parts);
                }
            }
        }
    }
    out
}

/// Whether the app wrote `text`: a name or a message may be cut, a phrase of ours may not.
fn ours(phrases: &[Vec<String>], text: &str) -> bool {
    phrases.iter().any(|parts| {
        if parts.len() == 1 {
            return parts[0] == text;
        }
        let Some(mut rest) = text.strip_prefix(parts[0].as_str()) else {
            return false;
        };
        for part in &parts[1..parts.len() - 1] {
            let Some(at) = rest.find(part.as_str()) else {
                return false;
            };
            rest = &rest[at + part.len()..];
        }
        rest.ends_with(parts.last().unwrap().as_str())
    })
}

fn scenes() -> Vec<Scene> {
    let mut out: Vec<Scene> = Vec::new();
    for &(name, build) in crate::app_spec::workbench(|_, _, _| false).scenes {
        // Windows of their own beside other apps, on a desktop only.
        if !matches!(name, "selection-window" | "selection-bar") {
            out.push((name.into(), Box::new(build)));
        }
    }
    let mut page = |panel: &'static str, provider: Option<&'static str>| {
        out.push((
            format!("{panel}:{}", provider.unwrap_or_default()),
            Box::new(move |s| {
                fixtures::settings(s);
                s.panel = Some(panel.into());
                fixtures::ed(s, "settings-mobile-reading", "on");
                if let Some(provider) = provider {
                    fixtures::ed(s, "providers-open", provider);
                }
            }),
        ));
    };
    for panel in [
        "settings",
        "appearance",
        "providers",
        "mail",
        "about",
        "storage",
        "owned-teams",
        "routines",
        "bot-menu",
        "chat-more",
        "owner-menu",
        "chat-thread-picker",
        "search",
        "usage",
        "screen",
        "cat",
    ] {
        page(panel, None);
    }
    for provider in ["claude", "codex", "openai", "openrouter"] {
        page("providers", Some(provider));
    }
    out.push((
        "calendar-card:detail".into(),
        Box::new(|s| {
            fixtures::chat(s);
            let event = serde_json::json!({
                "id": "evt-phone-1",
                "calendar_id": "primary",
                "title": "Design Review",
                "start": "2026-04-10T10:00:00Z",
                "end": "2026-04-10T11:00:00Z",
                "all_day": false,
                "place": "Room 3B",
                "url": "https://calendar.google.com/event?eid=evt-phone-1",
                "meeting_url": "https://meet.google.com/abc-defg-hij",
                "organizer": "Alice",
                "self_status": "needsAction",
                "description": "Agenda and rollout checklist.",
                "attendees": [
                    {"name": "Alice", "email": "alice@example.com", "status": "accepted", "self": false},
                    {"name": "Bob", "email": "bob@example.com", "status": "tentative", "self": false},
                    {"name": "Carol", "email": "carol@example.com", "status": "declined", "self": false},
                    {"name": "Me", "email": "me@example.com", "status": "needsAction", "self": true}
                ]
            });
            crate::view::connector_widget::calendar::open(s, "calendar", &event);
        }),
    ));
    out.push((
        "calendar-card:create".into(),
        Box::new(|s| {
            fixtures::chat(s);
            crate::view::connector_widget::calendar::create(s, "calendar");
        }),
    ));
    out.push((
        "pull-card:files".into(),
        Box::new(|s| {
            use crate::view::connector_widget::pull::{
                PullTab, active_paths_for_test, show_tab_for_test,
            };
            fixtures::pull_card(s);
            show_tab_for_test(s, PullTab::Files);
            if let Some((detail_path, files_path)) = active_paths_for_test(s) {
                if let Some(detail) = s.panel_cache.get_mut(&detail_path) {
                    detail["review_threads"] = serde_json::json!([{
                        "id": "th-1",
                        "path": "client-rune/src/view/connector_widget/pull.rs",
                        "line": 42,
                        "resolved": false,
                        "comments": [{"id": 101, "author": "alice", "body": "Check narrow width."}]
                    }]);
                }
                s.panel_cache.insert(
                    files_path,
                    serde_json::json!({
                        "files": [
                            {
                                "path": "client-rune/src/view/connector_widget/pull.rs",
                                "status": "modified",
                                "additions": 18,
                                "deletions": 9,
                                "patch": "@@ -40,3 +40,4 @@\n context\n-old\n+new\n+more"
                            },
                            {
                                "path": "client-rune/src/phone_language_tests.rs",
                                "status": "added",
                                "additions": 24,
                                "deletions": 0,
                                "patch": "@@ -0,0 +1,2 @@\n+line 1\n+line 2"
                            }
                        ],
                        "truncated": true,
                        "has_more": false
                    }),
                );
            }
        }),
    ));
    out.push((
        "pull-card:checks".into(),
        Box::new(|s| {
            use crate::view::connector_widget::pull::{
                PullTab, active_paths_for_test, show_tab_for_test,
            };
            fixtures::pull_card(s);
            show_tab_for_test(s, PullTab::Checks);
            if let Some((detail_path, _)) = active_paths_for_test(s)
                && let Some(detail) = s.panel_cache.get_mut(&detail_path)
            {
                detail["checks"] = serde_json::json!([
                    {"name": "ci / clippy", "status": "failed", "url": "https://github.com/genmuon/genmubot/runs/1"},
                    {"name": "ci / test", "status": "passed", "url": "https://github.com/genmuon/genmubot/runs/2"},
                    {"name": "ci / package", "status": "running"}
                ]);
            }
        }),
    ));
    out
}

/// What is wrong with one page. At the `largest` text on the smallest phone a phrase may end in
/// an ellipsis; nothing may lie over its neighbour or leave the screen.
fn faults(
    (name, build): &Scene,
    lang: &str,
    phrases: &[Vec<String>],
    (w, h, scale): (f32, f32, f32),
    largest: bool,
) -> Vec<String> {
    let mut s = State {
        language: lang.into(),
        ..State::default()
    };
    build(&mut s);
    s.ui_size = scale;
    let mut rt = Runtime::new(s, fixtures::window, (w, h), Env::new(false, 1.));
    rt.frame(0.);
    rt.settle_all();
    rt.frame(0.);
    let els = rt.elements();
    let up = |i: usize| std::iter::successors(els[i].parent, |&i| els[i].parent);
    let shown = |i: usize| {
        let el = &els[i];
        !el.exiting && el.opacity > 0.05 && el.visible[2] > 0. && el.visible[3] > 0.
    };
    let mut found = Vec::new();
    let mut fault = |i: usize, what: &str| {
        let near = std::iter::once(i)
            .chain(up(i))
            .find_map(|a| els[a].key.as_deref())
            .unwrap_or_default();
        if EXEMPT.iter().any(|key| near.starts_with(key)) {
            return;
        }
        let words = els[i].text.as_ref().or(els[i].label.as_ref());
        found.push(format!(
            "{lang} {w}pt {name} {near}: {what}: {:?} {:?}",
            words.map_or("", |words| words.as_str()),
            els[i].rect
        ));
    };
    let mut rows = std::collections::BTreeMap::<usize, Vec<usize>>::new();
    for (i, el) in els.iter().enumerate() {
        if let Some(parent) = el.parent
            && shown(i)
        {
            rows.entry(parent).or_default().push(i);
        }
    }
    let speaks = |i: usize| {
        (i..els.len())
            .take_while(|&j| j == i || up(j).any(|a| a == i))
            .any(|j| els[j].text.is_some() || els[j].label.is_some())
    };
    for kids in rows.values() {
        for (n, &a) in kids.iter().enumerate() {
            for &b in &kids[n + 1..] {
                let ([ax, ay, aw, ah], [bx, by, bw, bh]) = (els[a].rect, els[b].rect);
                let wide = (ax + aw).min(bx + bw) - ax.max(bx);
                let tall = (ay + ah).min(by + bh) - ay.max(by);
                // One wholly inside the other is a mark on it.
                let inside = wide > aw.min(bw) - 1. && tall > ah.min(bh) - 1.;
                if wide > 1.5
                    && tall > 0.5 * ah.min(bh)
                    && !inside
                    && !els[a].raised
                    && !els[b].raised
                    && speaks(a)
                    && speaks(b)
                {
                    fault(b, "lies over its neighbour");
                }
            }
        }
    }
    for (i, el) in els.iter().enumerate() {
        let ([x, _, ew, eh], [vx, _, vw, _]) = (el.rect, el.visible);
        if !shown(i) || ew <= 0. || eh <= 0. {
            continue;
        }
        let off = !up(i).any(|a| els[a].scroll_axes[0])
            && (vx > x + 1.5 || vx + vw < x + ew - 1.5 || x < -1.5 || x + ew > w + 1.5);
        let Some(text) = el.text.as_ref().filter(|text| !text.trim().is_empty()) else {
            if off
                && matches!(
                    el.role,
                    "button" | "tab" | "textbox" | "switch" | "checkbox" | "slider"
                )
            {
                fault(i, "control leaves its box");
            }
            continue;
        };
        if off && !el.truncate {
            fault(i, "words leave their box");
        }
        if largest {
            continue;
        }
        // Known limit: Korean uses the system's font, so its widths differ between machines.
        if el.text_cut && lang != "ko" && ours(phrases, text) {
            fault(i, "phrase cut short");
        }
        if el.text_cut && ew < 20. && text.chars().count() > 2 {
            fault(i, "nothing left of the words");
        }
        if let Some([tw, th]) = el.text_size {
            if !el.truncate && tw > ew - el.inset[0] - el.inset[2] + 1.5 {
                fault(i, "words wider than their box");
            }
            let line = el
                .text_style
                .as_ref()
                .map_or(20., |s| s.line_height * el.scale);
            let button = up(i).any(|a| matches!(els[a].role, "button" | "tab"));
            if (th / line).round() >= 3. && ew < 90. && (button || ours(phrases, text)) {
                fault(i, "squeezed into a column");
            }
        }
    }
    found
}

#[test]
#[ignore = "changes the process language; run localization_tests serially"]
fn localization_tests_phone_pages_keep_their_words_in_every_language() {
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            set_language("zh");
        }
    }
    let _restore = Restore;
    let scenes = scenes();
    let threads = std::thread::available_parallelism().map_or(4, usize::from);
    let mut found = BTreeSet::new();
    for &(lang, _) in &LANGUAGES {
        set_language(lang);
        let phrases = phrases(lang);
        let next = std::sync::atomic::AtomicUsize::new(0);
        // The language is the process's, so only the pages of one language run side by side.
        std::thread::scope(|scope| {
            let work = || {
                let mut found = Vec::new();
                while let Some(scene) =
                    scenes.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                {
                    if scene.0.starts_with("calendar-card:") || scene.0.starts_with("pull-card:") {
                        found.extend(faults(scene, lang, &phrases, (375., 2000., 100.), false));
                    }
                    found.extend(faults(scene, lang, &phrases, (360., 2000., 115.), false));
                    found.extend(faults(scene, lang, &phrases, (320., 700., 130.), true));
                }
                found
            };
            let all: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
            for one in all {
                found.extend(one.join().expect(lang));
            }
        });
    }
    assert!(
        found.is_empty(),
        "{} faults:\n{}",
        found.len(),
        found.into_iter().collect::<Vec<_>>().join("\n")
    );
}
