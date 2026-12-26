#[cfg(any(test, feature = "fixtures"))]
use crate::{fixtures, view::bot_details::Tab};
use crate::{model::State, view};
use rune::{AppSpec, Tx};
#[cfg(not(target_os = "macos"))]
use std::sync::OnceLock;

// Let macOS page in the original font tables on demand instead of retaining
// both compressed bytes and a heap copy in every desktop process.
#[cfg(target_os = "macos")]
pub(crate) fn fonts() -> &'static [&'static [u8]] {
    static FONTS: &[&[u8]] = &[include_bytes!("../assets/fonts/Allo.ttf")];
    // Prepare the shared system faces before Rune defers fallback loading for live
    // windows. Otherwise the title face can win while the first paragraph is shaped.
    static READY: std::sync::Once = std::sync::Once::new();
    if rune::text::fonts::system_fonts::system_fonts_enabled() {
        READY.call_once(|| {
            let mut text = rune::text::TextSystem::for_window(FONTS, (sans("zh"), MONO));
            text.load_installed("PingFang TC, Hiragino Sans");
        });
    }
    FONTS
}

#[cfg(target_os = "macos")]
fn title_font_bytes(language: &str) -> &'static [u8] {
    if matches!(language, "ja" | "zh-Hant") {
        include_bytes!("../assets/fonts/GenmuSerifJP.ttf")
    } else {
        include_bytes!("../assets/fonts/GenmuSerifSC.ttf")
    }
}

#[cfg(not(target_os = "macos"))]
/// Fonts common to all languages, inflated once for every window.
pub(crate) fn fonts() -> &'static [&'static [u8]] {
    static FONTS: OnceLock<&'static [&'static [u8]]> = OnceLock::new();
    FONTS.get_or_init(|| {
        let packed: &[&[u8]] = &[
            include_bytes!(concat!(env!("OUT_DIR"), "/Allo.ttf")),
            include_bytes!(concat!(env!("OUT_DIR"), "/NotoSansSC.ttf")),
            include_bytes!(concat!(env!("OUT_DIR"), "/NotoSansJP.ttf")),
            // Android 13 and later draw emoji from a COLRv1 font Rune can't paint; the app brings Noto
            // Color Emoji's bitmap build instead.
            #[cfg(target_os = "android")]
            include_bytes!(concat!(env!("OUT_DIR"), "/NotoColorEmoji.ttf")),
        ];
        let inflated: Vec<&'static [u8]> = packed
            .iter()
            .map(|bytes| {
                Box::leak(genmubot_client_core::packed::bytes(bytes).into_boxed_slice())
                    as &'static [u8]
            })
            .collect();
        Box::leak(inflated.into_boxed_slice())
    })
}

// The saved language is known only after AppSpec construction. Inflate the other
// title face only if a later language switch needs it (see theme::titled).
#[cfg(not(target_os = "macos"))]
fn title_font_bytes(language: &str) -> &'static [u8] {
    static SC: OnceLock<Box<[u8]>> = OnceLock::new();
    static JP: OnceLock<Box<[u8]>> = OnceLock::new();
    let (face, packed): (_, &[u8]) = if matches!(language, "ja" | "zh-Hant") {
        (
            &JP,
            include_bytes!(concat!(env!("OUT_DIR"), "/GenmuSerifJP.ttf")),
        )
    } else {
        (
            &SC,
            include_bytes!(concat!(env!("OUT_DIR"), "/GenmuSerifSC.ttf")),
        )
    };
    face.get_or_init(|| genmubot_client_core::packed::bytes(packed).into_boxed_slice())
}

pub(crate) fn register_title_font(language: &str) {
    rune::text::add_static_font(title_font_bytes(language));
}

pub(crate) const MONO: &str = "ui-monospace";

/// Kanji take the first CJK face that has them, so Japanese puts a Japanese face first; in a
/// Chinese face some kanji come out in Chinese shapes. Rune falls back to Segoe UI Symbol
/// before Segoe UI Emoji, and Symbol draws the older emoji (😀) as outlines; name the colour
/// font too. Traditional Chinese takes the system's own face; where there is none, the Japanese
/// kanji come closer to its shapes than the Simplified ones.
pub(crate) fn sans(language: &str) -> &'static str {
    match (language, cfg!(windows)) {
        ("ja", true) => {
            "Allo, Yu Gothic UI, Noto Sans JP, PingFang SC, Noto Sans SC, sans-serif, Segoe UI Emoji"
        }
        ("ja", false) => "Allo, Hiragino Sans, Noto Sans JP, PingFang SC, Noto Sans SC, sans-serif",
        ("zh-Hant", true) => {
            "Allo, Microsoft JhengHei UI, Noto Sans JP, Noto Sans SC, sans-serif, Segoe UI Emoji"
        }
        ("zh-Hant", false) => "Allo, PingFang TC, Noto Sans JP, Noto Sans SC, sans-serif",
        (_, true) => "Allo, PingFang SC, Noto Sans SC, Noto Sans JP, sans-serif, Segoe UI Emoji",
        (_, false) => "Allo, PingFang SC, Noto Sans SC, Noto Sans JP, sans-serif",
    }
}

thread_local! {
    static CHOSEN: std::cell::Cell<&'static str> = const { std::cell::Cell::new("") };
}

/// Keeps the fonts on the interface language; a change redraws every window.
pub(crate) fn follow_language(language: &str, tx: &mut Tx) {
    let wanted = sans(language);
    if CHOSEN.replace(wanted) != wanted {
        tx.add_static_font(title_font_bytes(language));
        tx.set_font_families(wanted, MONO);
    }
}

pub(crate) fn auxiliary_window() -> rune::WindowOptions {
    // Only the workbench owns a taskbar button. Keep Alt+Tab and keyboard focus.
    rune::WindowOptions::default()
        .borderless(true)
        .transparent(true)
        .windows(|options| options.skip_taskbar(true))
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub(crate) fn desktop_app<S: 'static>(spec: AppSpec<S>) -> rune::App<S> {
    let app = rune::App::new(spec);
    // Keep Han advances at one em, independent of display scale and optical tracking.
    #[cfg(target_os = "macos")]
    let app = app
        .family_features("PingFang SC", "'trak' 0")
        .family_features("PingFang TC", "'trak' 0");
    // Use grayscale DirectWrite for small CJK strokes on both opaque and glass surfaces.
    #[cfg(windows)]
    let app = app.font_smoothing(rune::FontSmoothing::DirectWrite);
    app
}

type WorkbenchPoll = fn(&mut State, f64, &mut Tx) -> bool;

static WORKBENCH_POLL: std::sync::Mutex<Option<WorkbenchPoll>> = std::sync::Mutex::new(None);

fn poll_workbench(state: &mut State, dt: f64, tx: &mut Tx) -> bool {
    let poll = WORKBENCH_POLL.lock().ok().and_then(|slot| *slot);
    let changed = poll.is_some_and(|f| f(state, dt, tx));
    crate::view::markdown::poll_formulas() || changed
}

/// How running text sets itself (docs/DESIGN.md), for the whole process: call it before any text is
/// laid out.
pub(crate) fn set_text_rules() {
    rune::text::set_cjk_latin_gap(true);
    rune::text::set_pretty_wrap(true);
}

pub fn workbench(poll: fn(&mut State, f64, &mut Tx) -> bool) -> AppSpec<State> {
    if let Ok(mut slot) = WORKBENCH_POLL.lock() {
        *slot = Some(poll);
    }
    set_text_rules();
    AppSpec {
        setup: Some(|state, wake| {
            register_title_font(&state.language);
            // Shared by the process: a test's own window must not take it from the test of it.
            if !cfg!(test) {
                crate::art::set_wake(Some(std::sync::Arc::clone(&wake)));
                let formula_wake = std::sync::Arc::clone(&wake);
                crate::view::markdown::wake_for_formulas(std::sync::Arc::new(move || {
                    let _ = crate::view::markdown::poll_formulas();
                    formula_wake();
                }));
            }
            state.images = Some(rune::ImageCache::new(wake));
        }),
        fonts: fonts(),
        families: (sans("zh"), MONO),
        min_size: Some((380.0, 500.0)),
        poll: Some(poll_workbench),
        #[cfg(not(any(test, feature = "fixtures")))]
        scenes: &[],
        #[cfg(any(test, feature = "fixtures"))]
        scenes: &[
            ("chat", fixtures::chat),
            ("tool-permission-notice", fixtures::tool_permission_notice),
            (
                "bot-exchange-chat",
                crate::view::bot_exchange::fixture::chat,
            ),
            ("bot-exchange", crate::view::bot_exchange::fixture::window),
            ("image-region", crate::view::content::image_region::scene),
            ("groups", fixtures::groups),
            ("working-room", fixtures::working_room),
            ("commander-plan", |s| {
                crate::view::coordination::fixture::scene(s, false)
            }),
            ("commander-board", |s| {
                crate::view::coordination::fixture::scene(s, true)
            }),
            ("models", fixtures::models),
            ("model-picker", fixtures::model_picker),
            ("model-switch-saving", |s| {
                fixtures::model_switch(s, crate::model::ModelChangeStatus::Saving(1))
            }),
            ("model-switch-failed", |s| {
                fixtures::model_switch(s, crate::model::ModelChangeStatus::Failed)
            }),
            ("settings", fixtures::settings),
            ("billing", fixtures::billing),
            ("screen", fixtures::screen),
            ("terminal", fixtures::terminal),
            ("bot-intro", fixtures::bot_intro),
            ("questions", fixtures::questions),
            ("question-multiple", fixtures::question_multiple),
            ("terminal-handoff", fixtures::terminal_handoff),
            ("connect-service", fixtures::connect_service),
            ("plans", fixtures::plans),
            ("market", fixtures::market),
            ("space", |s| fixtures::space(s, "")),
            ("space-mine", |s| fixtures::space(s, "mine")),
            ("space-select", |s| fixtures::space(s, "select")),
            ("space-select-move", |s| fixtures::space(s, "select-move")),
            ("space-select-delete", |s| {
                fixtures::space(s, "select-delete")
            }),
            ("space-deep", |s| fixtures::space(s, "deep")),
            ("space-deep-long", |s| fixtures::space(s, "deep-long")),
            ("space-bot", |s| fixtures::space(s, "bot")),
            ("space-trash", |s| fixtures::space(s, "trash")),
            ("space-history", |s| fixtures::space(s, "history")),
            ("space-search", |s| fixtures::space(s, "search")),
            ("widgets", fixtures::widgets),
            ("bot-list", fixtures::bot_list),
            ("phone-widgets", fixtures::phone_widgets),
            ("phone-me", fixtures::phone_me),
            ("phone-space", |s| fixtures::phone_space(s, "")),
            ("phone-space-mine", |s| fixtures::phone_space(s, "mine")),
            ("phone-space-select", |s| fixtures::phone_space(s, "select")),
            ("widget-checks", fixtures::widget_checks),
            ("board-games", fixtures::board_games),
            ("widget-gallery", fixtures::widget_gallery),
            ("chat-gallery", fixtures::chat_gallery),
            ("reply-chart", fixtures::reply_chart),
            ("reply-data", fixtures::reply_data),
            ("reply-data-found", |s| {
                fixtures::reply_data(s);
                s.search.highlight = Some((
                    12,
                    std::time::Instant::now() + std::time::Duration::from_secs(3600),
                ));
            }),
            ("chat-find", |s| {
                fixtures::reply_data(s);
                let at = std::time::Instant::now() + std::time::Duration::from_secs(3600);
                s.search.highlight = Some((12, at));
                let hit = |entry_id| crate::model::FindHit {
                    entry_id,
                    from: "bot".into(),
                    task_id: String::new(),
                };
                s.search.find = crate::model::Find {
                    open: true,
                    input: rune::TextEdit::new("450"),
                    hits: Some((1..=12).map(hit).collect()),
                    at: 2,
                    ..Default::default()
                };
                s.search.find.input.focused = true;
            }),
            ("reply-cards", fixtures::reply_cards),
            ("reply-form", fixtures::reply_form),
            ("reply-links", fixtures::reply_links),
            ("reply-tones", fixtures::reply_tones),
            ("chat-side", |s| {
                fixtures::chat_gallery(s);
                s.chat_side = true;
            }),
            ("recent-cards", fixtures::recent_cards),
            ("chat-side-tabs", |s| {
                fixtures::chat_gallery(s);
                s.chat_side = true;
                s.developer = true;
            }),
            ("chat-side-turns", fixtures::chat_side_turns),
            ("report-from-reply", |s| fixtures::report(s, true)),
            ("report-changes", |s| fixtures::report(s, false)),
            ("review-queue", fixtures::review_queue),
            ("repair-return", fixtures::repair_return),
            ("chat-side-profile", |s| {
                fixtures::chat_side(s, Tab::Profile)
            }),
            ("chat-side-memory", |s| fixtures::chat_side(s, Tab::Memory)),
            ("chat-side-library", |s| {
                fixtures::chat_side(s, Tab::Library)
            }),
            ("chat-side-access", |s| fixtures::chat_side(s, Tab::Access)),
            ("chat-side-routines", |s| {
                fixtures::chat_side(s, Tab::Routines)
            }),
            ("space-page", |s| fixtures::space_page(s, false)),
            ("space-page-memory", |s| fixtures::space_page(s, true)),
            ("space-page-ask", |s| fixtures::space_page_ai(s, true)),
            ("space-page-changed", |s| fixtures::space_page_ai(s, false)),
            ("space-page-notes", fixtures::space_page_notes),
            ("space-card-table", |s| fixtures::space_card_table(s, false)),
            ("space-card-sheet", crate::view::space::sheet::scene),
            ("space-card-text", fixtures::space_card_text),
            ("space-card-board", |s| fixtures::space_card_table(s, true)),
            ("space-card-empty", fixtures::space_card_empty),
            ("space-card-preview", fixtures::space_card_preview),
            ("space-card-image", fixtures::space_card_image),
            ("plan-account", fixtures::plan_account),
            ("plan-change", fixtures::plan_change),
            ("pay-paid", fixtures::pay_paid),
            ("pay-unconfirmed", fixtures::pay_unconfirmed),
            ("long-chat", fixtures::long_chat),
            ("animated-chat", fixtures::animated_chat),
            ("animated-long-chat", fixtures::animated_long_chat),
            ("update-ready", fixtures::update_ready),
            ("release-notes", fixtures::release_notes),
            ("old-data", fixtures::old_data),
            ("about-history", fixtures::about_history),
            ("update-downloading", fixtures::update_downloading),
            ("update-failed", fixtures::update_failed),
            ("startup-update", fixtures::startup_update),
            (
                "startup-update-downloading",
                fixtures::startup_update_downloading,
            ),
            ("startup-update-failed", fixtures::startup_update_failed),
            ("mail-signin", fixtures::mail_signin),
            ("shelf", fixtures::shelf),
            ("shelf-glance", fixtures::shelf_glance),
            ("shelf-github", fixtures::shelf_github),
            ("shelf-references", fixtures::shelf_references),
            ("github-widget", fixtures::github_widget),
            ("github-bot-status", fixtures::github_bot_status),
            ("member-team-github", fixtures::member_team_github),
            (
                "member-team-github-coexists",
                fixtures::member_team_github_coexists,
            ),
            ("member-team-github-pull", fixtures::member_team_github_pull),
            ("pull-card", fixtures::pull_card),
            ("pull-card-menu", fixtures::pull_card_menu),
            ("pull-card-bots", fixtures::pull_card_bots),
            ("github-repositories", fixtures::github_repositories),
            ("github-widget-new", fixtures::github_widget_new),
            ("calendar-widget", fixtures::calendar_widget),
            ("notion-widget", fixtures::notion_widget),
            ("notion-page", fixtures::notion_page),
            ("notion-page-edit", fixtures::notion_page_edit),
            ("notion-page-delete", fixtures::notion_page_delete),
            ("mail-outlook", fixtures::mail_outlook),
            ("mail-outlook-wait", fixtures::mail_outlook_wait),
            ("mail-inbox", fixtures::mail_inbox),
            ("mail-folders", fixtures::mail_folders),
            ("mail-grants", fixtures::mail_grants),
            ("mail-letter", fixtures::mail_letter),
            ("mail-compose", fixtures::mail_compose),
            ("mail-confirm", fixtures::mail_confirm),
            ("starting", fixtures::starting),
            ("composer-repository", fixtures::composer_repository),
            ("composer-mentions", fixtures::composer_mentions),
            ("selection-window", fixtures::selection_window),
            ("selection-bar", fixtures::selection_bar),
            ("chat-dev-corner", fixtures::chat_dev_corner),
            ("connections", fixtures::connections),
            ("connections-team", fixtures::connections_team),
            ("skills", |s| fixtures::skills(s, "")),
            ("skills-github", |s| fixtures::skills(s, "github")),
            ("github-connector", fixtures::github_connector),
            ("apple-connector", fixtures::apple_connector),
            ("usage", fixtures::usage),
            ("usage-wide", fixtures::usage_wide),
            ("usage-storage", fixtures::usage_storage),
            ("usage-empty", fixtures::usage_empty),
            ("setup-login", fixtures::setup_login),
            ("setup-language", fixtures::setup_language),
            ("setup-verify", fixtures::setup_verify),
            ("setup-servers", fixtures::setup_servers),
            ("setup-servers-offline", fixtures::setup_servers_offline),
            ("setup-team", |s| fixtures::setup_team(s, "")),
            ("setup-team-pending", |s| {
                fixtures::setup_team(s, "-pending")
            }),
            ("owned-teams", fixtures::owned_teams),
            ("owned-teams-new", fixtures::owned_teams_new),
            ("owned-teams-edit", fixtures::owned_teams_edit),
            ("owned-teams-menu", fixtures::owned_teams_menu),
            ("owned-teams-servers", fixtures::owned_teams_servers),
            ("team-subscribe", fixtures::team_subscribe),
            ("team-subscription", fixtures::team_subscription),
            ("personal-vault", fixtures::personal_vault),
            ("new-bot", fixtures::new_bot),
            ("team-shared-chat", fixtures::team_shared_chat),
            ("setup-models", fixtures::setup_models),
            ("setup-models-choice", fixtures::setup_models_choice),
            ("setup-look", fixtures::setup_look),
            ("setup-bot", fixtures::setup_bot),
            ("setup-bot-look", fixtures::setup_bot_look),
            ("setup-bot-details", fixtures::setup_bot_details),
            ("space-table", fixtures::space_table),
            ("space-table-menu", fixtures::space_table_menu),
            ("space-table-view", fixtures::space_table_view),
            ("space-table-board", fixtures::space_table_board),
            ("space-table-link", fixtures::space_table_link),
            ("space-table-person", fixtures::space_table_person),
        ],
        on_key: Some(view::window_key),
        ..AppSpec::new("Genmubot", (1280.0, 860.0), State::default, view::view)
    }
}

#[cfg(test)]
mod font_tests {
    /// The app's fonts alone: the full setup would also take the process-wide picture wake
    /// from a test that is waiting on it.
    fn font_spec() -> rune::AppSpec<crate::model::State> {
        let mut spec = super::workbench(|_, _, _| false);
        spec.setup = Some(|state, _| super::register_title_font(&state.language));
        spec.view = |_, _| rune::el();
        spec
    }

    #[test]
    #[cfg(any(target_os = "macos", windows))]
    fn desktop_body_faces_and_advances_are_stable_from_first_layout() {
        use rune::text::{TextLayout, fonts, resolved_family_of};
        #[cfg(target_os = "macos")]
        if !fonts::system_fonts::system_fonts_enabled()
            || fonts::system_fonts::installed_family_files("PingFang SC").is_empty()
        {
            return;
        }

        let spec = font_spec();
        // Interactive windows defer system fallbacks. Plain headless tests load them synchronously.
        let mut rt = fonts::face_weights::with_boot_async_system_fallbacks(
            std::sync::Arc::new(|| {}),
            || {
                super::desktop_app(spec)
                    .with_state(crate::model::State {
                        language: "zh".into(),
                        ..Default::default()
                    })
                    .headless_runtime((480., 640.), rune::Env::default())
            },
        );
        #[cfg(windows)]
        assert_eq!(rt.font_smoothing(), rune::FontSmoothing::DirectWrite);
        let kit = crate::theme::with_system(&rt.state, false);
        let title = crate::theme::title_font(&rt.state, &kit);
        let family = |text: &mut rune::text::TextSystem, sample: &str, style, scale| {
            let layout = text.layout_rich(sample, &[], style, scale, None);
            resolved_family_of(&TextLayout::Single(layout)).unwrap()
        };
        let expected = if cfg!(windows) {
            "Noto Sans SC"
        } else {
            "PingFang SC"
        };
        let sample = "\u{66f4}\u{65b0}\u{8bf4}\u{660e}";
        // Check the very first shape before a frame can drain background font arrivals.
        let regular = crate::theme::ui(14., 400.);
        assert_eq!(family(&mut rt.text, sample, regular, 1.), expected);
        rt.frame(0.);
        for scale in [1., 1.25, 2.] {
            for weight in [400., 500., 600.] {
                let body = crate::theme::ui(14., weight);
                assert_eq!(family(&mut rt.text, sample, body, scale), expected);
                let (width, _) = rt.text.measure(sample, body, scale);
                assert!((width - 56.).abs() < 0.05, "{scale}x {weight}: {width}");
                assert_eq!(family(&mut rt.text, "Bot 123", body, scale), "Allo");
                assert_eq!(family(&mut rt.text, sample, title, scale), "Genmu Serif SC");
            }
        }
    }

    #[test]
    fn title_faces_follow_the_language_and_reach_new_windows() {
        let spec = font_spec();
        let mut rt = spec
            .with_state(crate::model::State {
                language: "ja".into(),
                ..Default::default()
            })
            .headless_runtime((480., 640.), rune::Env::default());
        rt.frame(0.);
        for (language, expected) in [
            ("ja", "Genmu Serif JP"),
            ("zh", "Genmu Serif SC"),
            ("zh-Hant", "Genmu Serif JP"),
            ("en", "Genmu Serif SC"),
        ] {
            if language != rt.state.language {
                rt.update(|s, tx| {
                    s.language = language.into();
                    super::follow_language(language, tx);
                });
            }
            let kit = crate::theme::with_system(&rt.state, false);
            let title = crate::theme::title_font(&rt.state, &kit).family;
            assert_eq!(rt.text.resolved_family(title).as_deref(), Some(expected));
            let window = rune::text::TextSystem::for_window(
                super::fonts(),
                (super::sans(language), super::MONO),
            );
            assert_eq!(window.resolved_family(title).as_deref(), Some(expected));
        }
    }

    #[test]
    fn japanese_puts_a_japanese_face_before_the_chinese_ones() {
        let at = |list: &str, face: &str| list.find(face).unwrap();
        let ja = super::sans("ja");
        assert!(at(ja, "Noto Sans JP") < at(ja, "PingFang SC"));
        for other in ["zh", "en"] {
            let list = super::sans(other);
            assert!(
                at(list, "PingFang SC") < at(list, "Noto Sans JP"),
                "{other}"
            );
        }
    }
}
