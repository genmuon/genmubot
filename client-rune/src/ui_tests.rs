//! Interaction tests run the actual Rune view and input router with synthetic local data.
use super::*;
use crate::fixtures;
use crate::model::{SendOrigin, TeamChange};
use rune::{Env, Ime, Key, KeyEvent, Mods, Runtime, TextEdit};
use serde_json::{Value, json};

#[path = "ui_tests/bots.rs"]
mod bots;
#[path = "ui_tests/chat.rs"]
mod chat;
#[path = "ui_tests/composer.rs"]
mod composer;
#[path = "ui_tests/layout.rs"]
mod layout;
#[path = "ui_tests/mail_settings.rs"]
mod mail_settings;
#[path = "ui_tests/providers.rs"]
mod providers;
#[path = "ui_tests/selection.rs"]
mod selection;

/// A phone whose workbench starts this far from the left and the top of its window.
pub(crate) struct SafeArea(pub [f32; 2]);

impl crate::hooks::MobileHooks for SafeArea {
    fn insets(&self) -> [f32; 4] {
        [self.0[1], 0.0, 0.0, self.0[0]]
    }
}

impl crate::hooks::ClientHooks for SafeArea {
    fn mobile(&self) -> &dyn crate::hooks::MobileHooks {
        self
    }
}

fn state() -> State {
    State {
        ready: true,
        status: "已连接".into(),
        bots: vec![
            json!({"id":"alpha","name":"小助手","avatar_emoji":"🤖"}),
            json!({"id":"beta","name":"翻译","avatar_emoji":"🐱"}),
        ],
        selected: Some("alpha".into()),
        messages: vec![json!({"id":"hello","role":"assistant","text":"你好。今天想聊些什么？"})],
        fixture: true,
        new_bot_look: super::bot_avatar::Look::from_bot(&Value::Null),
        attachment_ready: ["alpha".to_owned(), "beta".to_owned()]
            .into_iter()
            .collect(),
        ..State::default()
    }
}

fn runtime(s: State, size: (f32, f32)) -> Runtime<State> {
    let mut rt = Runtime::new(s, view, size, Env::new(false, 1.0));
    rt.set_in_window_popup_menus(true);
    rt.set_on_popup_menu(Some(super::context_menu::open_popup));
    for _ in 0..4 {
        rt.frame(0.0);
    }
    rt.settle_all();
    rt.frame(0.0);
    rings(&rt);
    rt
}

/// A focused field's ring is drawn past its box, and a scroll view cuts what it holds. Fails
/// when a field in sight would lose the sides of its ring (`theme::ring_room` gives it room).
fn rings(rt: &Runtime<State>) {
    for e in rt.elements() {
        if e.key.as_deref() != Some("ring-reach") {
            continue;
        }
        let (r, v) = (e.rect, e.visible);
        // Up to the ring's own reach is the ring cut off; more is the field itself scrolled away.
        let cut = |by: f32| by > 0.5 && by <= crate::theme::RING + 0.01;
        assert!(
            !cut(v[0] - r[0]) && !cut(r[0] + r[2] - v[0] - v[2]),
            "{} 的聚焦描边左右被裁掉：{r:?} 只露出 {v:?}",
            e.path
        );
    }
}

/// A message's tools show while the pointer is over it.
fn hover(rt: &mut Runtime<State>, key: &str) {
    rt.settle_all();
    rt.frame(0.0);
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
    rt.pointer_move(0.0, 0.0);
    rt.frame(0.0);
    rt.pointer_move(x, y);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
}

fn click(rt: &mut Runtime<State>, key: &str) {
    rt.settle_all();
    rt.frame(0.0);
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    rings(rt);
}

/// Double-clicks selectable text `words` near its start, selecting a word of it; its rect.
fn double_click_text(rt: &mut Runtime<State>, words: &str) -> [f32; 4] {
    rt.settle_all();
    rt.frame(0.0);
    let rect = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some(words))
        .unwrap_or_else(|| panic!("missing {words}"))
        .rect;
    let (x, y) = (rect[0] + 5.0, rect[1] + rect[3] * 0.5);
    for _ in 0..2 {
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
    }
    rt.frame(0.0);
    rect
}

fn selection_bar_at(rt: &Runtime<State>) -> Option<[f32; 4]> {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("selection-bar"))
        .map(|e| e.rect)
}

fn click_chat_action(rt: &mut Runtime<State>, key: &str) {
    click(rt, conversation::MORE_MENU);
    click(rt, key);
}

fn upd(rt: &mut Runtime<State>, f: impl FnOnce(&mut State)) {
    rt.update(|s, _| f(s));
    rt.frame(0.0);
}

fn rect(rt: &Runtime<State>, key: &str) -> [f32; 4] {
    rt.presented(key).unwrap().0
}

fn settle_rt(rt: &mut Runtime<State>) {
    rt.settle_all();
    rt.frame(0.0);
}

fn key_press(rt: &mut Runtime<State>, key: Key) {
    key_mods(rt, key, Mods::default());
}

fn key_mods(rt: &mut Runtime<State>, key: Key, mods: Mods) {
    rt.key(KeyEvent { key, mods });
    rt.frame(0.0);
}

fn commit_ime(rt: &mut Runtime<State>, text: &str) {
    rt.ime(Ime::Commit(text.into()));
    rt.frame(0.0);
}

fn has_text(rt: &Runtime<State>, exact: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| e.text.as_deref() == Some(exact))
}

fn has_key_text(rt: &Runtime<State>, key: &str, text: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| e.key.as_deref() == Some(key) && e.text.as_deref() == Some(text))
}

fn has_key_in(rt: &Runtime<State>, key: &str, path: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| e.key.as_deref() == Some(key) && e.path.contains(path))
}

fn assert_texts(rt: &Runtime<State>, want: &[&str]) {
    let shown = all_texts(rt);
    for w in want {
        assert!(shown.iter().any(|t| t == w), "missing {w}: {shown:?}");
    }
}

fn assert_shows(rt: &Runtime<State>, want: &[&str]) {
    for w in want {
        assert!(shows(rt, w), "missing {w}");
    }
}

fn assert_hides(rt: &Runtime<State>, gone: &[&str]) {
    for g in gone {
        assert!(!shows(rt, g), "unexpected {g}");
    }
}

fn all_texts(rt: &Runtime<State>) -> Vec<String> {
    rt.elements().into_iter().filter_map(|e| e.text).collect()
}

fn has_action(rt: &Runtime<State>, f: impl Fn(&Action) -> bool) -> bool {
    rt.state.actions.iter().any(f)
}

fn last_act(rt: &Runtime<State>) -> Option<&Action> {
    rt.state.actions.last()
}

fn last_read(rt: &Runtime<State>) -> Option<&str> {
    match rt.state.actions.last() {
        Some(Action::ReadPanel(p)) => Some(p.as_str()),
        _ => None,
    }
}

fn tap(rt: &mut Runtime<State>, x: f32, y: f32) {
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
}

fn right_tap(rt: &mut Runtime<State>, x: f32, y: f32) {
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rt.frame(0.0);
}

fn right_click(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
    right_tap(rt, x, y);
}

fn has_read(rt: &Runtime<State>, path: &str) -> bool {
    rt.state
        .actions
        .iter()
        .any(|a| matches!(a, Action::ReadPanel(p) if p == path))
}

fn read_count(rt: &Runtime<State>, path: &str) -> usize {
    rt.state
        .actions
        .iter()
        .filter(|a| matches!(a, Action::ReadPanel(p) if p == path))
        .count()
}

fn team_req(rt: &Runtime<State>) -> (&str, &str, Option<&Value>) {
    match rt.state.actions.last() {
        Some(Action::Team { path, change, .. }) => {
            let method = match change {
                TeamChange::Post(_) => "POST",
                TeamChange::Put(_) => "PUT",
                TeamChange::Patch(_) => "PATCH",
                TeamChange::Delete => "DELETE",
            };
            (method, path.as_str(), change.body())
        }
        _ => panic!("not a team call"),
    }
}

fn assert_team(rt: &Runtime<State>, method: &str, path: &str, body: Option<Value>) {
    let (m, p, b) = team_req(rt);
    assert_eq!((m, p, b), (method, path, body.as_ref()));
}

fn last_provider_op(rt: &Runtime<State>) -> (&str, &str, Option<&str>, &Value) {
    match rt.state.actions.last() {
        Some(Action::ProviderOperation {
            id,
            operation,
            computer,
            body,
        }) => (id.as_str(), operation.as_str(), computer.as_deref(), body),
        _ => panic!("not a ProviderOperation"),
    }
}

fn assert_provider_op(rt: &Runtime<State>, id: &str, op: &str, computer: Option<&str>) {
    let (got_id, got_op, got_pc, _) = last_provider_op(rt);
    assert_eq!((got_id, got_op, got_pc), (id, op, computer));
}

fn el_key_rect(all: &[rune::ElementInfo], key: &str) -> [f32; 4] {
    all.iter()
        .find(|e| e.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("missing {key}"))
        .rect
}

fn el_text_rect(all: &[rune::ElementInfo], words: &str) -> [f32; 4] {
    all.iter()
        .find(|e| e.text.as_deref() == Some(words))
        .unwrap_or_else(|| panic!("missing {words}"))
        .rect
}

fn assert_shown(rt: &Runtime<State>, keys: &[&str]) {
    for k in keys {
        assert!(rt.find(k).is_some(), "expected {k}");
    }
}

fn assert_hidden(rt: &Runtime<State>, keys: &[&str]) {
    for k in keys {
        assert!(rt.find(k).is_none(), "unexpected {k}");
    }
}

trait StateExt {
    fn put(&mut self, path: impl Into<String>, value: Value);
    fn ed(&mut self, key: impl Into<String>, value: &str);
}

impl StateExt for State {
    fn put(&mut self, path: impl Into<String>, value: Value) {
        self.panel_cache.insert(path.into(), value);
    }
    fn ed(&mut self, key: impl Into<String>, value: &str) {
        self.edits.insert(key.into(), TextEdit::new(value));
    }
}

trait RtExt {
    fn has(&self, key: &str) -> bool;
    fn no(&self, key: &str) -> bool;
    fn shows(&self, words: &str) -> bool;
    fn has_text(&self, exact: &str) -> bool;
    fn read(&self, path: &str) -> bool;
    fn panel(&self) -> Option<&str>;
    fn edit(&self, key: &str) -> &str;
    fn shown(&self, keys: &[&str]);
    fn hidden(&self, keys: &[&str]);
    fn upd(&mut self, f: impl FnOnce(&mut State));
    fn tap_key(&mut self, key: &str);
    fn clicks(&mut self, keys: &[&str]);
    fn clear(&mut self);
    fn press(&mut self, key: &str);
    fn team_put(&self, path: &str, body: Value);
}

impl RtExt for Runtime<State> {
    fn has(&self, key: &str) -> bool {
        self.find(key).is_some()
    }
    fn no(&self, key: &str) -> bool {
        self.find(key).is_none()
    }
    fn shows(&self, words: &str) -> bool {
        shows(self, words)
    }
    fn has_text(&self, exact: &str) -> bool {
        has_text(self, exact)
    }
    fn read(&self, path: &str) -> bool {
        has_read(self, path)
    }
    fn panel(&self) -> Option<&str> {
        self.state.panel.as_deref()
    }
    fn edit(&self, key: &str) -> &str {
        self.state.edits[key].text.as_str()
    }
    fn shown(&self, keys: &[&str]) {
        assert_shown(self, keys);
    }
    fn hidden(&self, keys: &[&str]) {
        assert_hidden(self, keys);
    }
    fn upd(&mut self, f: impl FnOnce(&mut State)) {
        upd(self, f);
    }
    fn tap_key(&mut self, key: &str) {
        click(self, key);
    }
    fn clicks(&mut self, keys: &[&str]) {
        for key in keys {
            click(self, key);
        }
    }
    fn clear(&mut self) {
        self.update(|s, _| s.actions.clear());
    }
    fn press(&mut self, key: &str) {
        press(self, key);
    }
    fn team_put(&self, path: &str, body: Value) {
        assert_team(self, "PUT", path, Some(body));
    }
}

fn set_ed(rt: &mut Runtime<State>, key: &str, value: &str) {
    upd(rt, |s| s.ed(key, value));
}

fn open_rt(size: (f32, f32), setup: impl FnOnce(&mut State)) -> Runtime<State> {
    let mut s = state();
    setup(&mut s);
    runtime(s, size)
}

fn reads(rt: &Runtime<State>) -> Vec<String> {
    rt.state
        .actions
        .iter()
        .filter_map(|action| match action {
            Action::ReadPanel(path) => Some(path.clone()),
            _ => None,
        })
        .collect()
}

/// The open conversation's context (its context ring) as already asked for, so a test that
/// counts actions sees only its own.
fn context_already_read(s: &mut State) {
    if let Some(bot) = s.selected.clone() {
        s.replies.dev_context_read = Some((s.chat_view, s.backend_session));
        s.panel_cache
            .insert(crate::model::bookmarks_path(&bot), Value::Null);
    }
}

/// Chooses a computer on the providers page from its select: "primary", or a work computer's id.
fn pick_computer(rt: &mut Runtime<State>, id: &str) {
    let at = rt.state.panel_cache["/computers"]["computers"]
        .as_array()
        .and_then(|all| all.iter().skip(1).position(|computer| computer["id"] == id))
        .map_or(0, |at| at + 1);
    click(rt, "providers-computer-trigger");
    click(rt, &format!("option{at}"));
}

/// Opens a vendor that has no key yet from the list's add menu.
fn add_vendor(rt: &mut Runtime<State>, id: &str) {
    click(rt, "vendor-add-trigger");
    click(rt, &format!("vendor-add-{id}"));
}

fn provider_state() -> State {
    let mut s = state();
    s.panel = Some("providers".into());
    s.put("/providers", json!({"providers":[{"id":"codex","name":"Codex","installed":true,"enabled":true,"signed_in":true,"preferred":"gpt-test","hidden":[],"added":[],"models":[{"id":"gpt-test","name":"合成模型"}]}],"vendors":[],"presets":[]}));
    s
}

/// Whether the open provider's `⋯` menu offers `key`; the menu is closed again afterwards.
fn more_menu_has(rt: &mut Runtime<State>, key: &str) -> bool {
    rt.upd(|s| super::toggle_select(s, "provider-more"));
    let has = rt.has(key);
    rt.upd(|s| super::toggle_select(s, "provider-more"));
    has
}

fn question_answer_budget_runtime(first: &str, second: &str) -> Runtime<State> {
    let mut s = state();
    s.messages = vec![
        json!({"id":"q-entry","role":"question","text":"","action":{"id":"q","payload_hash":"shown","status":"pending","request":{"body":{"questions":[{"question":"第一题？","options":[]},{"question":"第二题？","options":[]}]}}}}),
    ];
    s.ed("answer-q-shown-0", first);
    s.ed("answer-q-shown-1", second);
    let mut rt = runtime(s, (1120.0, 780.0));
    click(&mut rt, "question-next-q");
    rt
}

/// A widget pane with `code` loaded into the real QuickJS runtime, as the host shows it.
fn widget_runtime(island: Value, code: &str) -> Runtime<State> {
    let mut s = state();
    let id = island["id"].as_str().unwrap().to_owned();
    s.islands = vec![island];
    widget::fixture_load(&mut s, &id, code, json!({}));
    runtime(s, (1280.0, 860.0))
}

fn shows(rt: &Runtime<State>, words: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| e.text.as_deref().is_some_and(|t| t.contains(words)))
}

fn reveal_in(rt: &mut Runtime<State>, scroll: &str, key: &str) {
    for _ in 0..30 {
        let page = rect(rt, scroll);
        let (_, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        let (top, bottom) = (page[1] + 4.0, page[1] + page[3] - 4.0);
        if (top..bottom).contains(&y) {
            return;
        }
        let by = if y > bottom { -150.0 } else { 150.0 };
        // In the page's side padding, never over a box that scrolls by itself.
        rt.wheel(page[0] + 8.0, page[1] + 40.0, by);
        rt.frame(0.0);
        settle_rt(rt);
    }
    panic!("{key} never came into view");
}

/// Scrolls a settings or company page until `key` is inside it.
fn reveal(rt: &mut Runtime<State>, key: &str) {
    let scroll = rt
        .state
        .hooks
        .navigation()
        .company_stage()
        .and_then(|c| c.management_page(&rt.state))
        .map_or_else(
            || {
                if stage::shows(&rt.state, stage::COMPANY) {
                    "company-scroll".into()
                } else {
                    "settings-page-scroll".into()
                }
            },
            |page| format!("company-scroll-{page}"),
        );
    reveal_in(rt, &scroll, key);
}

pub(crate) fn press(rt: &mut Runtime<State>, key: &str) {
    reveal(rt, key);
    click(rt, key);
}

/// Property tests over the real view for bugs fixed in it.
mod view_properties {
    use super::*;
    use proptest::prelude::*;

    #[derive(Debug, Clone)]
    enum Step {
        Type(usize),
        Width(f32),
    }

    fn settle(rt: &mut Runtime<State>) {
        rt.frame(0.0);
        settle_rt(rt);
    }

    fn composer_height(rt: &Runtime<State>) -> f32 {
        rect(rt, "composer")[3]
    }

    /// Typed into an opened, focused composer at `width`.
    fn typed(width: f32, words: &str) -> Runtime<State> {
        let mut rt = open_rt((width, 800.0), fixtures::models);
        click(&mut rt, "composer-input/scroll/input");
        if !words.is_empty() {
            rt.ime(Ime::Commit(words.into()));
        }
        for _ in 0..3 {
            settle(&mut rt);
        }
        rt
    }

    #[test]
    fn composer_grows_with_text_and_stays_expanded_across_idle_panel_and_bot_switches() {
        for width in [1180.0, 390.0] {
            let mut rt = typed(width, "");
            rt.poll = Some(super::poll_motion);
            let one_line = composer_height(&rt);
            if width == 1180.0 {
                // A previously saved small height must not trap a multi-line draft on one line.
                rt.state.composer_height = Some(34.0);
                settle(&mut rt);
            }
            let text = "第一行\n第二行\n第三行\n第四行\n第五行\n第六行\n第七行";
            rt.ime(Ime::Commit(text.into()));
            settle(&mut rt);
            let pasted = composer_height(&rt);
            assert!(pasted > one_line + 60.0);

            // Staying idle or switching away to another panel and back keeps the grown height.
            rt.frame(15.0);
            settle(&mut rt);
            assert!((composer_height(&rt) - pasted).abs() < 1.0);

            rt.update(|s, _| s.panel = Some("settings".into()));
            rt.frame(15.0);
            settle(&mut rt);
            rt.update(|s, _| s.panel = None);
            settle(&mut rt);
            assert!((composer_height(&rt) - pasted).abs() < 1.0);

            // Switching to another bot (empty draft) and back restores the grown height immediately.
            let first = rt.state.selected.clone().expect("selected bot");
            let other = rt
                .state
                .bots
                .iter()
                .find_map(|b| {
                    b["id"]
                        .as_str()
                        .filter(|id| *id != first)
                        .map(str::to_owned)
                })
                .expect("second bot");
            rt.update(|s, _| s.select_bot(other));
            settle(&mut rt);
            assert!((composer_height(&rt) - one_line).abs() < 1.0);

            rt.frame(15.0);
            settle(&mut rt);
            rt.update(|s, _| s.select_bot(first.clone()));
            settle(&mut rt);
            assert!((composer_height(&rt) - pasted).abs() < 1.0);
            assert_eq!(rt.state.composer.text, text);

            // A single wrapped paragraph (no newlines) also stays grown across bot switches.
            let long_single =
                "这是一段很长的单行文字用来验证自动换行撑高后切出再切回来不会缩小".repeat(3);
            rt.update(|s, _| {
                s.composer = TextEdit::new(&long_single);
                s.composer_edited();
            });
            for _ in 0..3 {
                settle(&mut rt);
            }
            let wrapped = composer_height(&rt);
            assert!(wrapped > one_line + 14.0);
            let other = rt
                .state
                .bots
                .iter()
                .find_map(|b| {
                    b["id"]
                        .as_str()
                        .filter(|id| *id != first)
                        .map(str::to_owned)
                })
                .expect("second bot");
            rt.update(|s, _| s.select_bot(other));
            settle(&mut rt);
            rt.update(|s, _| s.select_bot(first));
            for _ in 0..3 {
                settle(&mut rt);
            }
            assert!((composer_height(&rt) - wrapped).abs() < 1.0);

            // Clearing the text shrinks smoothly back to one line.
            rt.update(|s, _| {
                s.composer = TextEdit::new("");
                s.composer_edited();
                s.composer_height = None;
            });
            for _ in 0..3 {
                settle(&mut rt);
            }
            assert!((composer_height(&rt) - one_line).abs() < 1.0);
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(16))]

        /// Whether the composer is one line depends only on the words in it and the
        /// window's width now, never on the widths and words it went through.
        #[test]
        fn the_composer_line_depends_only_on_the_words_and_the_width_now(
            start in prop::sample::select(vec![700.0f32, 920.0, 1180.0]),
            steps in prop::collection::vec(
                prop_oneof![
                    (1usize..30).prop_map(Step::Type),
                    prop::sample::select(vec![700.0f32, 920.0, 1180.0, 1600.0]).prop_map(Step::Width),
                ],
                1..6,
            ),
        ) {
            let mut width = start;
            let mut rt = typed(width, "");
            for step in &steps {
                match step {
                    Step::Type(n) => rt.ime(Ime::Commit("写".repeat(*n))),
                    Step::Width(w) => {
                        width = *w;
                        rt.set_viewport((width, 800.0), 1.0);
                    }
                }
                for _ in 0..3 {
                    settle(&mut rt);
                }
            }
            let words = rt.state.composer.text.clone();
            let direct = typed(width, &words);
            let (went, straight) = (composer_height(&rt), composer_height(&direct));
            // Nor on whether the words were typed or are a draft kept from before.
            let mut s = state();
            fixtures::models(&mut s);
            s.composer = TextEdit::new(&words);
            let mut kept = runtime(s, (width, 800.0));
            for _ in 0..3 {
                settle(&mut kept);
            }
            prop_assert!((composer_height(&kept) - straight).abs() < 1.0, "a kept draft of {} chars", words.chars().count());
            prop_assert!(
                (went - straight).abs() < 1.0,
                "{} chars at {}: {} after {:?} from {}, {} typed at once",
                words.chars().count(), width, went, steps, start, straight
            );
        }
    }

    /// The counterexample the property found before the room was kept per shape: narrowed into
    /// the phone layout, whose one line hides the other keys, the words fit again.
    #[test]
    fn narrowed_to_the_phone_layout_words_that_fit_fold_back_to_one_line() {
        let mut rt = typed(920.0, &"写".repeat(25));
        let line = composer_height(&typed(700.0, &"写".repeat(25)));
        assert!(
            composer_height(&rt) > line + 14.0,
            "25 characters open the box at 920"
        );
        rt.set_viewport((700.0, 800.0), 1.0);
        for _ in 0..3 {
            settle(&mut rt);
        }
        assert!((composer_height(&rt) - line).abs() < 1.0);
    }
}
