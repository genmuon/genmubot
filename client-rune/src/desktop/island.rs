//! The conversation's Dynamic Island at the top of the screen: the big island taken out of the
//! chat's header into an overlay over other apps, as the side usage bar is. At rest it is the open
//! Bot's face in a bubble; a click, or anything to say, unfolds it into the open conversation
//! (the face, the conversation's title with its switcher, the Bot and its engine) with, at its
//! end, what the Bots are up to: the service gone, Bots waiting for you, a Bot at work. A reply,
//! a finished or failed run or an approval while Genmubot is behind other windows unfolds under
//! the title for a few seconds. A click on any of these brings Genmubot forward where it points;
//! the switcher's list also closes a conversation. On unless Settings › General › Dynamic Island
//! turns it off; a phone, a narrow window or a computer without overlays keeps the island in the
//! window.
use super::edge::{Look, PressWatch, remember};
use super::notifications::{Notice, Observer, Preferences, Target};
use crate::model::{Action, State};
use crate::theme::{FocusHalo, font, tr};
use crate::view::icons;
use rune::{App, AppHandle, Cx, El, OverlayHandle, col, row, text};
use serde_json::Value;
use std::cell::Cell;
use std::path::PathBuf;
use std::time::{Duration, Instant};

mod cards;

const NAME: &str = "Genmubot island";
/// The island at its widest, and the room its window leaves around it for its shadow.
/// Kept compact (368pt instead of 440pt) so working pills never sprawl across the desktop while
/// still leaving room for normal Bot/provider subtitles beside status lines.
const WIDTH: f32 = 368.0;
/// Cap on the title/subtitle column inside the island: tighter while a working/waiting status
/// sits beside it, roomier when unfolded at rest.
const WORDS_BUSY: f32 = 152.0;
const WORDS_OPEN: f32 = 204.0;
const PAD: f32 = 16.0;
const WIN_W: f32 = WIDTH + 2.0 * PAD;
/// Breathing room from the left and right screen edges when dragged all the way to a side.
const EDGE_GAP: f32 = 6.0;
/// Usable horizontal track inside the full-width overlay window (`WIN_W - 2 * EDGE_GAP`).
const TRACK: f32 = WIN_W - 2.0 * EDGE_GAP;
/// The island's own height, the news line it unfolds, a conversation in the switcher's list and
/// the gap above that list.
const ISLAND: f32 = 44.0;
const NEWS: f32 = 36.0;
const ROW: f32 = 32.0;
const LIST_FOOTER: f32 = 34.0;
const GAP: f32 = 6.0;
/// The switcher's list across (320 was too wide; 256 fits the longest footer, French), and the
/// island's full width while a row asks whether to delete, so the whole question fits.
const LIST: f32 = 256.0;
const ASKING: f32 = WIDTH;
/// Magnetic snap radius back to top-center when dragging the island near its default home.
const SNAP_CENTER: f32 = 18.0;
/// From the screen's top to the window: on a Mac, the pill then sits under even a notched
/// MacBook's menu bar (about 38 points); Windows counts from the work area's top already.
// Known limit: a fixed margin, not the menu bar's measured height; read NSScreen's visibleFrame if
// an auto-hidden menu bar leaves too much of a gap.
#[cfg(target_os = "macos")]
const MARGIN: f32 = 28.0;
#[cfg(not(target_os = "macos"))]
const MARGIN: f32 = 0.0;
/// How long normal and alert news stay unfolded, plus minimum grace after pointer leaves.
const SHOWN_FOR: Duration = Duration::from_secs(6);
const SHOWN_ALERT_FOR: Duration = Duration::from_secs(8);
const HOVER_GRACE: Duration = Duration::from_millis(1500);
/// Brief inline confirmation toast after clicking an option or approval directly on the island.
const FEEDBACK_FOR: Duration = Duration::from_millis(1200);
/// While the switcher's list is open, how often a press outside it is looked for.
const OUTSIDE: Duration = Duration::from_millis(50);
const FADE: Duration = Duration::from_millis(200);
/// How long the unfolded island waits, with nothing to say and the pointer away, before it
/// folds back to the bubble.
const FOLD_AFTER: Duration = Duration::from_secs(2);
/// The bubble becoming the island and back: SwiftUI's `.snappy`, as iOS moves its own island.
const MORPH: rune::Spring = rune::Spring::SNAPPY;
/// The Bot's face in the island, and around it in the bubble.
const FACE: f32 = 32.0;
/// Past this much travel a press on the island moved it, and opens nothing.
const MOVED: f32 = 3.0;
/// Duration of the brief tactile pop after clicking the island.
const TAP_FEEDBACK: Duration = Duration::from_millis(140);

/// What the island's end says, the most pressing first.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Status {
    Offline,
    Waiting {
        count: u64,
        bot: String,
    },
    /// `line` is what the chat says beside its dots, and `nap` the cat's z's for dots.
    Working {
        count: usize,
        bot: String,
        line: String,
        nap: bool,
    },
}

/// As the avatar reads it: `working`, or an older backend's lock on the engine.
fn working(bot: &Value) -> bool {
    bot["working"]
        .as_bool()
        .unwrap_or(bot["can_change_provider"] == false)
}

/// The other Bots in a word: the service gone, then approvals and questions waiting, then
/// Bots at work. Nothing at rest.
pub(crate) fn status(s: &State) -> Option<Status> {
    if !s.ready {
        return Some(Status::Offline);
    }
    let id = |bot: &Value| bot["id"].as_str().unwrap_or_default().to_owned();
    let pending = |bot: &Value| bot["pending_actions"].as_u64().unwrap_or(0);
    let count: u64 = s.bots.iter().map(pending).sum();
    if count > 0 {
        let bot = s
            .bots
            .iter()
            .find(|bot| s.selected.as_deref() == Some(id(bot).as_str()) && pending(bot) > 0)
            .or_else(|| s.bots.iter().find(|bot| pending(bot) > 0));
        if let Some(bot) = bot {
            return Some(Status::Waiting {
                count,
                bot: id(bot),
            });
        }
    }
    let fallback_actions = cards::collect(s);
    if let Some(first) = fallback_actions.first() {
        return Some(Status::Waiting {
            count: fallback_actions.len() as u64,
            bot: first.home_bot.clone(),
        });
    }
    let count = s.bots.iter().filter(|bot| working(bot)).count();
    let working_bot = s
        .bots
        .iter()
        .find(|bot| s.selected.as_deref() == Some(id(bot).as_str()) && working(bot))
        .or_else(|| s.bots.iter().find(|bot| working(bot)));
    working_bot.map(|bot| {
        // The open conversation's run says what the chat says; another Bot names itself so
        // the user always knows which Bot is running in the background.
        let bot_id = id(bot);
        let is_selected = s.selected.as_deref() == Some(bot_id.as_str());
        let (task, step) = s
            .thinking
            .first()
            .filter(|_| is_selected)
            .map_or((bot_id.as_str(), ""), |(task, _, step)| (task, step));
        let base_line = crate::view::conversation::working_line(bot, task, step);
        let line = if is_selected {
            base_line
        } else {
            let name = bot["name"]
                .as_str()
                .filter(|n| !n.is_empty())
                .unwrap_or("Bot");
            format!("{name} · {base_line}")
        };
        Status::Working {
            count,
            line,
            nap: bot["avatar_shape"] == "shape_13",
            bot: bot_id,
        }
    })
}

/// What the main window hands the island: its look, the open conversation and the status.
#[derive(Clone, PartialEq)]
struct Shown {
    look: Look,
    language: String,
    bot: Value,
    /// The shown Bot plus any group-chat members its avatar mosaic reads from `State::bots`.
    bots: Vec<Value>,
    active_thread: Option<Value>,
    company_conversation_model: Value,
    title: String,
    subtitle: String,
    /// The conversations to switch to, when there is more than one, and which is open.
    choices: Vec<(Option<String>, String)>,
    /// Pending approval/question count per row in `choices`.
    choice_pending: Vec<u64>,
    deletable: Vec<String>,
    /// Whether the open Bot allows starting a fresh thread from the switcher footer.
    can_new_thread: bool,
    /// Approvals waiting in the Bot's other conversations, for the switcher's badge.
    other_pending: u64,
    thread: Option<String>,
    status: Option<Status>,
    /// Interactive questions & approvals surfaced directly beneath the Dynamic Island.
    actions: Vec<cards::ActionItem>,
}

/// Screens that replace the workbench, where no previous account's island or news should float.
fn blocked(s: &State) -> bool {
    s.onboarding.active() || s.recovering_account || s.startup_update || s.fatal.is_some()
}

/// The shown Bot, plus up to four non-room member Bots when it is a group chat so
/// `art::avatar_in` draws the member mosaic rather than a fallback robot.
fn avatar_bots(s: &State, bot: &Value) -> Vec<Value> {
    let mut bots = vec![bot.clone()];
    if let Some(members) = bot["members"].as_array() {
        bots.extend(
            s.bots
                .iter()
                .filter(|member| !member["members"].is_array() && members.contains(&member["id"]))
                .take(4)
                .cloned(),
        );
    }
    bots
}

/// The island wanted for `s`: switched on, in a wide window, with a conversation open.
fn wanted(s: &State) -> Option<Shown> {
    if !s.screen_island || crate::view::island_dock::narrow(s) || blocked(s) {
        return None;
    }
    shown(s)
}

fn shown(s: &State) -> Option<Shown> {
    let id = s.selected.as_deref()?;
    let bot = s.bots.iter().find(|bot| bot["id"] == id)?;
    let name = bot["name"].as_str().unwrap_or("Bot");
    use crate::view::conversation::{
        can_start_thread, choice_pending_approvals, conversation_choices, heading, island_pending,
        may_close,
    };
    let (title, subtitle, _) = heading(s, id, Some(bot), name);
    let all_choices = conversation_choices(s, id);
    let picker = all_choices.len() > 1;
    let choices = if picker { all_choices } else { Vec::new() };
    let choice_pending = choices
        .iter()
        .enumerate()
        .map(|(i, (target, _))| choice_pending_approvals(s, Some(bot), i, target.as_deref()))
        .collect();
    let active_thread = s
        .thread
        .as_deref()
        .and_then(|thread| s.threads.iter().find(|tab| tab["id"] == thread).cloned());
    Some(Shown {
        look: Look::of(s),
        language: s.language.clone(),
        bot: bot.clone(),
        bots: avatar_bots(s, bot),
        active_thread,
        company_conversation_model: s.company_conversation_model.clone(),
        title,
        subtitle,
        deletable: choices
            .iter()
            .filter_map(|(thread, _)| thread.clone())
            .filter(|thread| may_close(s, thread))
            .collect(),
        can_new_thread: can_start_thread(s, id, Some(bot)),
        other_pending: island_pending(s, Some(bot), picker),
        choices,
        choice_pending,
        thread: s.thread.clone(),
        status: status(s),
        actions: cards::collect(s),
    })
}

/// Account/session/team identity for the news observer so switching scope always re-seeds cleanly.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ObserverScope {
    session: Option<u32>,
    owner: Option<String>,
    company: Option<String>,
    user: Option<String>,
    me: Option<String>,
}

impl ObserverScope {
    fn of(s: &State) -> Self {
        Self {
            session: s.backend_session,
            owner: s.boot["owner"].as_str().map(str::to_owned),
            company: s.boot["team"]["company"].as_str().map(str::to_owned),
            user: s.boot["team"]["user"].as_str().map(str::to_owned),
            me: s.boot["team"]["me"].as_str().map(str::to_owned),
        }
    }
}

#[derive(Clone, Debug)]
struct NewsBanner {
    notice: Notice,
    danger: bool,
    expires: Instant,
    /// Remaining lifetime frozen while the user hovers over the island reading the banner.
    paused: Option<Duration>,
}

impl NewsBanner {
    fn new(notice: Notice, danger: bool) -> Self {
        let ttl = if danger { SHOWN_ALERT_FOR } else { SHOWN_FOR };
        Self {
            notice,
            danger,
            expires: Instant::now() + ttl,
            paused: None,
        }
    }
}

pub(crate) struct Island {
    view: State,
    main: AppHandle<State>,
    handle: Option<OverlayHandle<Island>>,
    shown: Option<Shown>,
    /// The switcher's list is open, and the pointer is over the island or that list/card.
    open: bool,
    hover: [bool; 2],
    press_watch: PressWatch,
    /// The news unfolded under the title, with hover-to-pause lifetime.
    news: Option<NewsBanner>,
    /// Brief inline confirmation after answering a question or approving/rejecting directly.
    feedback: Option<(String, Instant)>,
    /// Active item index and transient option selections for the interactive waiting drawer.
    card_index: usize,
    card_draft: cards::CardDraft,
    /// Whether the user explicitly collapsed the waiting card into the compact status pill.
    drawer_collapsed: bool,
    /// Action IDs seen on the last sync so a brand-new question/approval re-expands the drawer.
    last_action_ids: Vec<String>,
    /// Last measured height of `"screen-island-card"` so overlay window sizing stays exact.
    measured_card_h: Cell<f32>,
    /// With nothing to say the island is its Bot's face in a bubble, until a
    /// click unfolds it; `rest` is since when the unfolded one has had nothing holding it open.
    folded: bool,
    rest: Option<Instant>,
    /// The list's row under the pointer, which shows its trash key, and the conversation a
    /// pressed trash key asks about.
    over: Option<usize>,
    asking: Option<String>,
    size: (f32, f32),
    /// The island goes wherever it is dragged, its window's top-left from the
    /// main display's, kept in `place_file`; None is the top's middle.
    at: Option<[f32; 2]>,
    place_file: PathBuf,
    /// The pointer's `(offset, down_pointer)` when the drag began, and how far it has gone.
    grab: Option<([f32; 2], [f32; 2])>,
    moved: f32,
    /// True while the overlay has been explicitly hidden so avatar animations pause off-screen.
    hidden: bool,
    /// True while a pointer press is held down before it turns into a drag.
    pressing: bool,
    /// Brief spring pop on click release for tactile feedback in both folded and unfolded states.
    tap_until: Option<Instant>,
    /// Last laid-out width of the unfolded pill, used to anchor smoothly near screen edges.
    unfolded_width: Cell<f32>,
}

pub(crate) struct Bar {
    handle: OverlayHandle<Island>,
    last: Option<Shown>,
    /// This computer's switch, as the side usage bar keeps its own.
    file: PathBuf,
    saved: Option<bool>,
    /// The banners' own reading of `/bots`, here for the news the island unfolds.
    observer: Observer,
    scope: Option<ObserverScope>,
}

pub(crate) fn install(
    app: &mut App<State>,
    main: AppHandle<State>,
    profile: &std::path::Path,
) -> Bar {
    let size = (WIDTH + 2.0 * PAD, ISLAND + NEWS + 2.0 * PAD);
    let spec = rune::OverlaySpec::new(NAME, size, view)
        .edge(rune::ScreenEdge::Top)
        .margin(MARGIN)
        .align(rune::Align::Center)
        .inset(0.0)
        .interactive(true)
        .options(rune::OverlayOptions {
            input: rune::OverlayInput::Regions,
            ..Default::default()
        })
        // A Bot's face is a picture: without the cache its place stays empty.
        .setup(|island, wake| island.view.images = Some(rune::ImageCache::new(wake)));
    let place_file = profile.join("screen-island-place");
    let handle = app.overlay(spec.poll(tick), Island::new(main, size, place_file));
    let own = handle.clone();
    handle.update(move |island, _| {
        island.handle = Some(own);
        island.move_to(island.at);
    });
    Bar {
        handle,
        last: None,
        file: profile.join("screen-island"),
        saved: None,
        observer: Observer::default(),
        scope: None,
    }
}

impl Bar {
    /// Shows the open conversation while the setting is on, and tells the chat's header whether
    /// the island left it. True when that changed. Cheap when nothing did: the desktop poll calls
    /// it every turn.
    pub(crate) fn sync(&mut self, state: &mut State) -> bool {
        remember(&self.file, &mut self.saved, &mut state.screen_island);
        // Onboarding, account/team scope swaps, session resets and empty snapshots start afresh,
        // so another account's or session's Bots are never shown as news.
        let news = if blocked(state) || state.bots.is_empty() {
            self.observer = Observer::default();
            self.scope = None;
            None
        } else {
            let scope = ObserverScope::of(state);
            if self.scope.as_ref() != Some(&scope) {
                self.observer = Observer::default();
                self.scope = Some(scope);
            }
            self.observer.set_focused(super::focused());
            self.observer
                .observe(
                    &state.bots,
                    Preferences {
                        enabled: true,
                        show_preview: state.notification_preview,
                    },
                )
                .pop()
        };
        let wanted = wanted(state);
        let out = wanted.is_some() && self.handle.availability() != rune::Availability::Unavailable;
        let changed = state.screen_island_out != out;
        state.screen_island_out = out;
        if let Some(news) = news.filter(|_| out) {
            let danger = state
                .bots
                .iter()
                .find(|bot| bot["id"] == news.target.bot.as_str())
                .is_some_and(|bot| {
                    bot["unread_failed"] == true
                        || bot["last_failed"] == true
                        || bot["unread_routine_alert"] == true
                        || bot["routine_alert"] == true
                });
            let ttl = if danger { SHOWN_ALERT_FOR } else { SHOWN_FOR };
            self.handle.update(move |island, tx| {
                island.news = Some(NewsBanner::new(news, danger));
                island.place();
                tx.wake_after(ttl);
            });
        }
        if wanted == self.last {
            return changed;
        }
        let reduced = state.motion.reduced_motion();
        match &wanted {
            Some(shown) => {
                let shown = shown.clone();
                let reveal = self.last.is_none();
                self.handle.update(move |island, tx| {
                    island.apply_shown(shown);
                    if reveal && let Some(handle) = &island.handle {
                        if reduced {
                            handle.show();
                        } else {
                            handle.fade_in(FADE);
                        }
                    }
                    tx.wake_after(Duration::ZERO);
                });
            }
            None => self.handle.update_if(move |island, _| {
                island.hide(reduced);
                false
            }),
        }
        self.last = wanted;
        changed
    }
}

impl Island {
    fn new(main: AppHandle<State>, size: (f32, f32), place_file: PathBuf) -> Self {
        let at = std::fs::read_to_string(&place_file).ok().and_then(|saved| {
            let (x, y) = saved.trim().split_once(',')?;
            let x = x.parse::<f32>().ok().filter(|v| v.is_finite())?;
            let y = y.parse::<f32>().ok().filter(|v| v.is_finite())?;
            Some([x, y])
        });
        Island {
            at,
            place_file,
            grab: None,
            moved: 0.0,
            hidden: false,
            pressing: false,
            tap_until: None,
            unfolded_width: Cell::new(WIDTH),
            view: State::default(),
            main,
            handle: None,
            shown: None,
            open: false,
            hover: [false; 2],
            press_watch: PressWatch::default(),
            news: None,
            feedback: None,
            card_index: 0,
            card_draft: cards::CardDraft::default(),
            drawer_collapsed: false,
            last_action_ids: Vec::new(),
            measured_card_h: Cell::new(0.0),
            folded: true,
            rest: None,
            over: None,
            asking: None,
            size,
        }
    }

    fn set_open(&mut self, open: bool) {
        self.open = open;
        if !open {
            self.hover[1] = false;
            (self.over, self.asking) = (None, None);
        }
        self.press_watch.reset();
    }

    /// Something to say, an interactive card waiting, or the list open: stay unfolded.
    fn busy(&self) -> bool {
        self.open
            || self.news.is_some()
            || self.feedback.is_some()
            || self
                .shown
                .as_ref()
                .is_some_and(|shown| shown.status.is_some() || !shown.actions.is_empty())
    }

    fn folded(&self) -> bool {
        self.folded && !self.busy()
    }

    fn active_card(&self) -> Option<(&cards::ActionItem, usize, usize)> {
        if self.open || self.drawer_collapsed {
            return None;
        }
        let shown = self.shown.as_ref()?;
        if shown.actions.is_empty() {
            return None;
        }
        let idx = self.card_index.min(shown.actions.len() - 1);
        Some((&shown.actions[idx], idx, shown.actions.len()))
    }

    fn apply_shown(&mut self, shown: Shown) {
        let bot_changed = self
            .shown
            .as_ref()
            .is_some_and(|prev| prev.bot["id"] != shown.bot["id"]);
        let choices_changed = self
            .shown
            .as_ref()
            .is_some_and(|prev| prev.choices != shown.choices);
        shown.look.clone().apply(&mut self.view);
        self.view.language = shown.language.clone();
        self.view.selected = shown.bot["id"].as_str().map(str::to_owned);
        self.view.thread = shown.thread.clone();
        self.view.bots = shown.bots.clone();
        self.view.threads = shown.active_thread.clone().into_iter().collect();
        self.view.company_conversation_model = shown.company_conversation_model.clone();
        if shown.choices.is_empty() || bot_changed {
            self.set_open(false);
        } else {
            if self
                .asking
                .as_ref()
                .is_some_and(|id| !shown.deletable.contains(id))
            {
                self.asking = None;
            }
            if choices_changed {
                self.over = None;
            }
        }
        let next_ids: Vec<String> = shown.actions.iter().map(|item| item.id.clone()).collect();
        let has_brand_new = next_ids.iter().any(|id| !self.last_action_ids.contains(id));
        if next_ids.is_empty() {
            self.drawer_collapsed = false;
            self.card_index = 0;
            self.card_draft.clear();
            self.measured_card_h.set(0.0);
        } else {
            if has_brand_new {
                self.drawer_collapsed = false;
                if let Some(pos) = next_ids
                    .iter()
                    .position(|id| !self.last_action_ids.contains(id))
                {
                    self.card_index = pos;
                }
            } else {
                self.card_index = self.card_index.min(next_ids.len() - 1);
            }
            let current = &shown.actions[self.card_index];
            if self.card_draft.action_id != current.id
                || self.card_draft.payload_hash != current.payload_hash
            {
                self.measured_card_h.set(0.0);
            }
            self.card_draft.sync(current);
        }
        self.last_action_ids = next_ids;
        self.shown = Some(shown);
        self.hidden = false;
        self.place();
    }

    fn hide(&mut self, reduced: bool) {
        if let Some(handle) = &self.handle {
            if reduced {
                handle.hide();
            } else {
                handle.fade_out(FADE);
            }
        }
        self.hidden = true;
        self.pressing = false;
        self.grab = None;
        self.moved = 0.0;
        self.tap_until = None;
        self.set_open(false);
        self.hover = [false; 2];
        crate::art::hover_control(&self.view, "island", false);
        crate::art::pointer(&self.view, None, false);
        self.news = None;
        self.feedback = None;
        self.measured_card_h.set(0.0);
        self.place();
    }

    /// The switcher's list as long as the screen leaves room for.
    // Known limit: past that, the oldest conversations are left off; the window's switcher still
    // lists them all. Rune's overlays drop the wheel, so a scrolling list needs edge.rs's watch.
    fn rows(&self) -> usize {
        self.shown.as_ref().map_or(0, rows)
    }

    /// The window's size: the island, room for its news, and either the switcher list or the
    /// interactive waiting card when open, with room for shadows.
    fn height(&self) -> f32 {
        let below = if self.open {
            GAP + self.rows() as f32 * ROW + LIST_FOOTER + 8.0
        } else if let Some((item, _, _)) = self.active_card() {
            let est = cards::estimate_height(item, self.card_draft.step);
            let measured = self.measured_card_h.get();
            GAP + est.max(measured) + 4.0
        } else {
            0.0
        };
        2.0 * PAD + ISLAND + NEWS + below
    }

    fn place(&mut self) {
        let size = (WIDTH + 2.0 * PAD, self.height());
        let resized = size != self.size;
        if resized {
            self.size = size;
            if let Some(handle) = &self.handle {
                handle.resize(size);
            }
        }
        if resized {
            self.sync_window_position(super::edge::screen());
        }
    }

    /// Keeps the actual OS overlay window within the screen's vertical bounds when expanded near
    /// the bottom edge without overwriting the user's saved `self.at`.
    fn sync_window_position(&self, screen: Option<(f32, f32)>) {
        let Some(handle) = &self.handle else { return };
        match self.at {
            Some([vx, y]) => {
                let win_x = window_x(vx, self.size.0, screen);
                let win_y = window_y(y, self.size.1, screen);
                handle.place(rune::ScreenEdge::Top, win_y);
                handle.set_align(rune::Align::Start, win_x);
            }
            None => {
                handle.place(rune::ScreenEdge::Top, MARGIN);
                handle.set_align(rune::Align::Center, 0.0);
            }
        }
    }

    /// The virtual centered window top-left: where the island was dragged, else the top's middle.
    /// Near the left or right screen edges this extends past `[0, screen_w - size.0]` by up to
    /// `max_shift(ISLAND)` while the actual OS window clamps inside the screen and the pill slides
    /// smoothly inside the window all the way to `EDGE_GAP` from either bezel.
    fn origin(&self) -> [f32; 2] {
        self.at.unwrap_or_else(|| {
            let width = super::edge::screen().map_or(self.size.0, |(w, _)| w);
            [(width - self.size.0) / 2.0, MARGIN]
        })
    }

    /// Current width of the visible pill (44pt folded orb or last measured unfolded width).
    fn current_pill_width(&self) -> f32 {
        if self.folded() {
            ISLAND
        } else {
            self.unfolded_width.get().clamp(ISLAND, WIDTH)
        }
    }

    /// Effective virtual origin of the currently visible pill so grabbing an unfolded pill near a
    /// screen edge responds immediately without dead-zone lag.
    fn effective_origin(&self, screen: Option<(f32, f32)>) -> [f32; 2] {
        let [vx, y] = self.origin();
        let win_x = window_x(vx, self.size.0, screen);
        let half = max_shift(self.current_pill_width());
        let shift = (vx - win_x).clamp(-half, half);
        [win_x + shift, y]
    }

    /// Horizontal offset of the pill's center relative to the OS window's center.
    fn horizontal_shift(&self, screen: Option<(f32, f32)>) -> f32 {
        let Some([vx, _]) = self.at else {
            return 0.0;
        };
        vx - window_x(vx, self.size.0, screen)
    }

    /// Puts the island at `at`, kept on the main display, or back at the top's middle.
    fn move_to(&mut self, at: Option<[f32; 2]>) {
        self.move_to_for(at, ISLAND);
    }

    fn move_to_for(&mut self, at: Option<[f32; 2]>, pill_w: f32) {
        self.move_to_for_screen(at, pill_w, super::edge::screen());
    }

    fn move_to_for_screen(
        &mut self,
        at: Option<[f32; 2]>,
        pill_w: f32,
        screen: Option<(f32, f32)>,
    ) {
        self.at = at.map(|at| keep_on_for(at, self.size, pill_w, screen));
        self.sync_window_position(screen);
    }

    /// Fires a brief tactile bounce on both the island shell and the Bot avatar.
    fn tap(&mut self) {
        self.tap_until = Some(Instant::now() + TAP_FEEDBACK);
        crate::art::poke_control(&self.view, "island");
    }

    /// Whether the press that just ended dragged the island rather than pressing it.
    fn dragged(&self) -> bool {
        self.moved > MOVED
    }

    /// Consumes a completed drag's press-suppression so subsequent keyboard activation works.
    fn take_dragged(&mut self) -> bool {
        if self.dragged() {
            self.moved = 0.0;
            true
        } else {
            false
        }
    }

    /// A click on the bubble unfolds it. One on the title: the switcher's list, or Genmubot
    /// itself with only one conversation.
    fn press(&mut self) {
        if self.take_dragged() {
            return;
        }
        self.tap();
        if self.folded() {
            self.folded = false;
        } else if self
            .shown
            .as_ref()
            .is_some_and(|shown| !shown.choices.is_empty())
        {
            self.set_open(!self.open);
            self.place();
        } else {
            self.main.open();
        }
    }

    /// Switches the main window to `target`, one of the open Bot's conversations, and shows it.
    fn choose(&mut self, target: Option<String>) {
        let bot = self.view.selected.clone();
        self.main.update(move |s, _| {
            if s.selected == bot {
                crate::view::panels::close(s);
                crate::view::stage::close(s);
                if s.thread != target {
                    s.select_thread(target);
                }
            }
        });
        self.main.open();
        self.set_open(false);
        self.place();
    }

    /// Closes `thread`, one of the open Bot's conversations, as the window's Close this
    /// conversation does once confirmed: its row has asked. The list stays open for the next.
    fn delete(&mut self, thread: String) {
        let bot = self.view.selected.clone();
        self.asking = None;
        self.main.update(move |s, _| {
            if s.selected == bot {
                crate::view::conversation::close_asked(s, &thread);
            }
        });
    }

    /// Brings Genmubot forward at what the news or the status is about.
    fn go(&mut self, target: Target) {
        if self.take_dragged() {
            return;
        }
        self.tap();
        self.main.update(move |s, _| super::go_to(s, target));
        self.main.open();
        self.news = None;
        self.set_open(false);
        self.place();
    }

    pub(super) fn open_url(&mut self, url: String) {
        if self.take_dragged() {
            return;
        }
        self.tap();
        self.main.update(move |s, _| {
            s.dispatch(Action::OpenUrl(url));
        });
    }

    fn set_feedback(&mut self, msg: String) {
        self.feedback = Some((msg, Instant::now() + FEEDBACK_FOR));
        self.news = None;
        self.place();
    }

    fn toggle_drawer(&mut self) {
        self.tap();
        self.set_open(false);
        self.drawer_collapsed = !self.drawer_collapsed;
        if !self.drawer_collapsed {
            self.folded = false;
        }
        self.place();
    }

    fn step_card(&mut self, delta: isize) {
        let Some(shown) = &self.shown else { return };
        let len = shown.actions.len();
        if len <= 1 {
            return;
        }
        self.card_index = (self.card_index as isize + delta).rem_euclid(len as isize) as usize;
        self.card_draft.sync(&shown.actions[self.card_index]);
        self.measured_card_h.set(0.0);
        self.place();
    }

    fn pick_option(&mut self, item: &cards::ActionItem, step_idx: usize, option: String) {
        let cards::CardKind::Question { steps } = &item.kind else {
            return;
        };
        let Some(step) = steps.get(step_idx) else {
            return;
        };
        self.card_draft.sync(item);
        if steps.len() == 1 && !step.multiple {
            let action = cards::answer_action(item, option.clone(), false);
            self.main.update(move |s, _| {
                if s.ready && !s.busy {
                    s.dispatch(action);
                }
            });
            self.tap();
            self.card_draft.clear();
            self.set_feedback(genmubot_client_core::i18n::t("已选择：{0}", &[&option]));
            return;
        }
        let entry = self.card_draft.chosen.entry(step_idx).or_default();
        if !step.multiple {
            *entry = vec![option];
            if step_idx + 1 < steps.len() {
                self.card_draft.step = step_idx + 1;
                self.measured_card_h.set(0.0);
            }
        } else if let Some(pos) = entry.iter().position(|v| v == &option) {
            entry.remove(pos);
        } else {
            entry.push(option);
        }
        self.place();
    }

    fn step_question(&mut self, delta: isize) {
        let Some((item, _, _)) = self.active_card() else {
            return;
        };
        let cards::CardKind::Question { steps } = &item.kind else {
            return;
        };
        if steps.len() <= 1 {
            return;
        }
        let next = (self.card_draft.step as isize + delta)
            .clamp(0, steps.len().saturating_sub(1) as isize) as usize;
        self.card_draft.step = next;
        self.measured_card_h.set(0.0);
        self.place();
    }

    fn submit_question_draft(&mut self, item: &cards::ActionItem) {
        let cards::CardKind::Question { steps } = &item.kind else {
            return;
        };
        self.card_draft.sync(item);
        let Some(answer) = cards::format_answers(steps, &self.card_draft.chosen) else {
            return;
        };
        let action = cards::answer_action(item, answer, false);
        self.main.update(move |s, _| {
            if s.ready && !s.busy {
                s.dispatch(action);
            }
        });
        self.tap();
        self.card_draft.clear();
        self.set_feedback(tr("已提交回答"));
    }

    fn skip_question(&mut self, item: &cards::ActionItem, is_secret: bool) {
        let answer = if is_secret {
            String::new()
        } else {
            tr("跳过")
        };
        let action = cards::answer_action(item, answer, is_secret);
        self.main.update(move |s, _| {
            if s.ready && !s.busy {
                s.dispatch(action);
            }
        });
        self.tap();
        self.card_draft.clear();
        self.set_feedback(tr("已跳过"));
    }

    fn decide_approval(&mut self, item: &cards::ActionItem, allow: bool) {
        let action = cards::approve_action(item, allow);
        self.main.update(move |s, _| {
            if s.ready && !s.busy {
                s.dispatch(action);
            }
        });
        self.tap();
        self.set_feedback(tr(if allow { "已允许" } else { "已拒绝" }));
    }

    fn new_thread(&mut self) {
        let bot = self.view.selected.clone();
        self.tap();
        self.main.update(move |s, _| {
            if s.ready && s.selected == bot {
                crate::view::panels::close(s);
                crate::view::stage::close(s);
                s.dispatch(Action::NewThread);
            }
        });
        self.main.open();
        self.set_open(false);
        self.place();
    }

    fn open_window(&mut self) {
        self.tap();
        self.main.open();
        self.set_open(false);
        self.place();
    }

    fn dismiss_news(&mut self) {
        self.news = None;
        self.feedback = None;
        self.place();
    }
}

/// A drag anywhere on the island moves it, following the pointer on the screen: the window
/// moves under the drag's own points, and near either horizontal screen edge the pill slides
/// inside the full-width overlay window so it reaches all the way to `EDGE_GAP` from the bezel.
fn drag(island: &mut Island, drag: &mut rune::Drag, tx: &mut rune::Tx) {
    drag_with(
        island,
        drag.phase,
        drag.cancelled(),
        super::edge::pointer(),
        super::edge::screen(),
        tx,
    );
}

fn drag_with(
    island: &mut Island,
    phase: rune::Phase,
    cancelled: bool,
    pointer: Option<[f32; 2]>,
    screen: Option<(f32, f32)>,
    tx: &mut rune::Tx,
) {
    match phase {
        rune::Phase::Down => {
            island.pressing = true;
            island.tap_until = None;
            island.moved = 0.0;
            island.grab = pointer.map(|[px, py]| {
                let [x, y] = island.effective_origin(screen);
                ([px - x, py - y], [px, py])
            });
            tx.wake_after(Duration::ZERO);
        }
        rune::Phase::Move => {
            let (Some([px, py]), Some((offset, down))) = (pointer, island.grab) else {
                return;
            };
            let dist = (px - down[0]).abs() + (py - down[1]).abs();
            island.moved = island.moved.max(dist);
            if island.dragged() {
                island.pressing = false;
                let next = [px - offset[0], py - offset[1]];
                let pill_w = island.current_pill_width();
                island.move_to_for_screen(Some(next), pill_w, screen);
            }
        }
        rune::Phase::Up if island.dragged() && !cancelled => {
            island.pressing = false;
            island.grab = None;
            let snapped_home = island.at.is_some_and(|[x, y]| {
                if let Some((w, _)) = screen {
                    let center_x = (w - island.size.0) / 2.0;
                    (x - center_x).abs() <= SNAP_CENTER && (y - MARGIN).abs() <= SNAP_CENTER
                } else {
                    false
                }
            });
            if snapped_home {
                island.move_to_for_screen(None, island.current_pill_width(), screen);
                let _ = std::fs::remove_file(&island.place_file);
            } else if let Some([x, y]) = island.at {
                let _ = std::fs::write(&island.place_file, format!("{},{}", x.round(), y.round()));
            }
            tx.wake_after(Duration::ZERO);
        }
        rune::Phase::Up => {
            island.pressing = false;
            island.grab = None;
            tx.wake_after(Duration::ZERO);
        }
    }
}

/// Maximum horizontal shift of a pill of width `pill_w` away from the overlay window's center
/// while staying `EDGE_GAP` inside the window on both sides.
fn max_shift(pill_w: f32) -> f32 {
    ((TRACK - pill_w.clamp(ISLAND, WIDTH)) / 2.0).max(0.0)
}

/// Actual OS window X clamped inside `[0, screen_w - win_w]` so the unfolded pill and switcher
/// list never clip off-screen.
fn window_x(vx: f32, win_w: f32, screen: Option<(f32, f32)>) -> f32 {
    let Some((w, _)) = screen else { return vx };
    vx.clamp(0.0, (w - win_w).max(0.0))
}

/// Actual OS window Y clamped inside `[0, screen_h - win_h]` so expanding a switcher list or
/// interactive choice card near the bottom of the screen never clips buttons off-screen.
fn window_y(vy: f32, win_h: f32, screen: Option<(f32, f32)>) -> f32 {
    let Some((_, h)) = screen else { return vy };
    vy.clamp(0.0, (h - win_h).max(0.0))
}

/// Normalized horizontal alignment `0.0` (left) .. `0.5` (center) .. `1.0` (right) inside `TRACK`.
fn horizontal_anchor(shift: f32, width: f32) -> f32 {
    let half = max_shift(width);
    if half <= 0.5 {
        0.5
    } else {
        ((shift / half) * 0.5 + 0.5).clamp(0.0, 1.0)
    }
}

/// `at` clamped so the visible pill of width `pill_w` stays within `EDGE_GAP` of both left and
/// right screen edges, and inside the screen vertically.
fn keep_on_for(
    at: [f32; 2],
    size: (f32, f32),
    pill_w: f32,
    screen: Option<(f32, f32)>,
) -> [f32; 2] {
    let Some((w, h)) = screen else { return at };
    let reach = max_shift(pill_w);
    [
        at[0].clamp(-reach, (w - size.0).max(0.0) + reach),
        at[1].clamp(0.0, (h - ISLAND - 2.0 * PAD).max(0.0)),
    ]
}

/// `at` moved as little as keeps the folded island bubble on a screen of `screen`.
#[cfg(test)]
fn keep_on(at: [f32; 2], size: (f32, f32), screen: Option<(f32, f32)>) -> [f32; 2] {
    keep_on_for(at, size, ISLAND, screen)
}

fn rows(shown: &Shown) -> usize {
    let most = super::edge::screen().map_or(12, |(_, h)| ((h - 200.0) / ROW).max(3.0) as usize);
    shown.choices.len().min(most)
}

/// Folds the news once it has been up long enough (pausing while hovered), expires inline
/// feedback pulses, folds the list after a press elsewhere, and advances avatar animations.
fn tick(island: &mut Island, now: f64, tx: &mut rune::Tx) -> bool {
    let mut changed = false;
    let now_inst = Instant::now();
    if let Some(until) = island.tap_until {
        if now_inst >= until {
            island.tap_until = None;
            changed = true;
        } else {
            tx.wake_after(until.saturating_duration_since(now_inst));
        }
    }
    if let Some((_, until)) = &island.feedback {
        if now_inst >= *until {
            island.feedback = None;
            island.place();
            changed = true;
        } else {
            tx.wake_after(until.saturating_duration_since(now_inst));
        }
    }
    if let Some(banner) = &mut island.news {
        if island.hover[0] {
            if banner.paused.is_none() {
                banner.paused = Some(banner.expires.saturating_duration_since(now_inst));
            }
        } else {
            if let Some(rem) = banner.paused.take() {
                banner.expires = now_inst + rem.max(HOVER_GRACE);
            }
            if now_inst >= banner.expires {
                island.news = None;
                island.place();
                changed = true;
            } else {
                tx.wake_after(banner.expires.saturating_duration_since(now_inst));
            }
        }
    }
    // Sync window height if a wrapped interactive card measured taller than our initial estimate.
    if island.active_card().is_some() && (island.height() - island.size.1).abs() > 1.0 {
        island.place();
    }
    // The first look after opening only baselines the counter, ignoring the click that opened it.
    if island.open {
        if island.press_watch.check() && !island.hover.contains(&true) {
            island.set_open(false);
            island.place();
            changed = true;
        }
        tx.wake_after(OUTSIDE);
    } else {
        island.press_watch.reset();
    }
    // With nothing to say and the pointer away, the unfolded island folds back to the bubble.
    if island.busy() || island.folded || island.hover.contains(&true) {
        island.folded &= !island.busy();
        island.rest = None;
    } else {
        let idle = island.rest.get_or_insert_with(Instant::now).elapsed();
        if idle >= FOLD_AFTER {
            (island.folded, island.rest) = (true, None);
            changed = true;
        } else {
            tx.wake_after(FOLD_AFTER - idle);
        }
    }
    let visible = island.shown.is_some() && !island.hidden;
    changed |= crate::art::poll_in::<Island>(&island.view, now, visible, island.pressing, tx);
    changed
}

/// Theme-matched backdrop for the screen island and its switcher list.
///
/// Rune skips `.fill(...)` on elements carrying `.system_material(...)` whenever native materials
/// are active (macOS), so in `flow` mode the system Liquid Glass sits on the outer shell while
/// the inner container paints the theme's `sheet` tint (86%–96%, following `glass_tint` and
/// `glass_colors`) and hairline border. In `solid` and `clay` modes — and on platforms without
/// native glass — the shell paints directly with the theme's opaque face instead of an
/// uncomposited `liquid::slot`.
fn surface_shell(
    key: &'static str,
    content: El,
    s: &State,
    k: &rune_kit::Kit,
    radius: f32,
    motion: Option<rune::Spring>,
) -> El {
    let mut outer = col().key(key).radius(radius);
    if let Some(spring) = motion {
        outer = outer.motion(spring);
    }
    if s.glass_mode == "clay" {
        let clay_shadow = crate::theme::parse("#45423f").expect("clay shadow");
        return outer
            .fill(rune::Color::WHITE)
            .border(0.5, k.c.layer_03)
            .shadow(10.0, 28.0, clay_shadow.alpha(0.07))
            .shadow(2.0, 0.0, clay_shadow.alpha(0.06))
            .child(content);
    }
    let shadow_far = rune::Shadow {
        y: 6.0,
        blur: 18.0,
        color: rune::Color::BLACK.alpha(if k.dark { 0.45 } else { 0.16 }),
        ..Default::default()
    };
    let shadow_near = rune::Shadow {
        y: 1.0,
        blur: 2.0,
        color: rune::Color::BLACK.alpha(if k.dark { 0.28 } else { 0.08 }),
        ..Default::default()
    };
    if s.glass_mode == "solid" || !super::anywhere::glassy(s) {
        return outer
            .fill(crate::theme::sheet(s, k))
            .border(0.5, k.c.border_base)
            .box_shadow(shadow_far)
            .box_shadow(shadow_near)
            .child(content);
    }
    let tint = (s.glass_tint / 100.0).clamp(0.0, 1.0);
    let veil_alpha = 0.86 + 0.10 * tint;
    let face = crate::theme::sheet(s, k).alpha(veil_alpha);
    let mut veil = content
        .key(format!("{key}-veil"))
        .radius(radius)
        .fill(face)
        .border(0.5, k.c.border_base);
    if let Some(spring) = motion {
        veil = veil.motion(spring);
    }
    outer
        .system_material(rune::SystemMaterial::Glass)
        .box_shadow(shadow_far)
        .box_shadow(shadow_near)
        .child(veil)
}

/// The island's end: the service gone or what waits for you, the latter in the warning's own
/// colours, or a Bot at work as the chat shows one: its dots and what it says it is doing.
fn status_key(k: &rune_kit::Kit, status: &Status, has_cards: bool, calm: bool) -> El {
    use genmubot_client_core::i18n::t;
    let warning = crate::theme::status(k.dark, crate::theme::Kind::Warning);
    let danger = crate::theme::status(k.dark, crate::theme::Kind::Danger);
    let dot = |fill: rune::Color| {
        rune::el()
            .size(6.0, 6.0)
            .radius(crate::theme::radius::PILL)
            .fill(fill)
            .a11y_hidden()
    };
    let word = |words: &str, color: rune::Color| {
        text(words)
            .font(font(k, 12.0, 500.0))
            .color(color)
            .max_lines(1)
    };
    let key = row()
        .key("screen-island-status")
        .role("button")
        .focusable(true)
        .focus_halo(k, crate::theme::radius::PILL)
        .h(28.0)
        .px(9.0)
        .gap(6.0)
        .center_y()
        .radius(crate::theme::radius::PILL)
        .hover(crate::theme::hover_fill(k))
        .press(k.c.pressed);
    let is_waiting = matches!(status, Status::Waiting { .. });
    let (key, words, target) = match status {
        Status::Offline => {
            let words = tr("服务未连接");
            let key = key
                .fill(danger.surface)
                .child(dot(danger.fill))
                .child(word(&words, danger.ink));
            (key, words, None)
        }
        Status::Waiting { count, bot } => {
            let words = t("{0} 项等你处理", &[&count.to_string()]);
            let key = key
                .fill(warning.surface)
                .child(dot(warning.fill))
                .child(word(&words, warning.ink));
            (key, words, Some(bot))
        }
        Status::Working {
            count,
            bot,
            line,
            nap,
        } => {
            // More than one at work: how many more, after the first one's line.
            let more = (*count > 1).then(|| {
                row()
                    .h(18.0)
                    .px(6.0)
                    .center_y()
                    .radius(crate::theme::radius::PILL)
                    .fill(k.c.text_base.alpha(0.08))
                    .child(word(&format!("+{}", count - 1), k.c.text_weak))
                    .a11y_hidden()
            });
            let words = match count {
                1 => line.clone(),
                _ => format!("{line} · {}", t("{0} 个 Bot 在工作", &[&count.to_string()])),
            };
            let key = key
                .gap(8.0)
                .child(crate::view::parts::thinking_dots(k, *nap, calm))
                .child(crate::view::parts::shimmer(k, line, calm))
                .children(more);
            (key, words, Some(bot))
        }
    };
    let target = target.map(|bot| Target {
        bot: bot.clone(),
        tab: None,
    });
    key.label(words)
        .on_drag(drag)
        .on_press(move |island: &mut Island, tx: &mut rune::Tx| {
            if island.take_dragged() {
                return;
            }
            if is_waiting && has_cards {
                island.toggle_drawer();
                tx.wake_after(Duration::ZERO);
                return;
            }
            match target.clone() {
                Some(target) => {
                    island.go(target);
                    tx.wake_after(Duration::ZERO);
                }
                None => {
                    island.tap();
                    island.main.open();
                    tx.wake_after(Duration::ZERO);
                }
            }
        })
}

/// How the island stands, apart from what it shows.
#[derive(Clone, Copy)]
struct Pose<'a> {
    /// The news unfolded under the title, and whether it is a failure/alert notice.
    news: Option<(&'a Notice, bool)>,
    /// Brief inline confirmation text shown after answering/approving directly on the island.
    feedback: Option<&'a str>,
    /// Active interactive waiting card `(item, index, total, draft)` drawn below the pill.
    card: Option<(&'a cards::ActionItem, usize, usize, &'a cards::CardDraft)>,
    /// The switcher's list is open.
    open: bool,
    /// Folded to the Bot's face in a bubble.
    folded: bool,
    /// Pointer is hovering the top pill (reveals the news dismiss button).
    pill_hovered: bool,
    /// The list's row whose trash key shows, and the conversation a pressed one asks about.
    over: Option<usize>,
    asking: Option<&'a str>,
    /// Reduced motion.
    calm: bool,
    /// Pointer held down on the island before dragging.
    pressing: bool,
    /// Brief click-release spring pop is active.
    tapping: bool,
    /// Horizontal offset of the pill's center relative to the overlay window's center.
    shift: f32,
    /// Current target width of the pill (used to map `shift` cleanly to flex alignment).
    pill_width: f32,
}

fn view(island: &Island, cx: &mut Cx<Island>) -> El {
    let Some(shown) = &island.shown else {
        return rune::el();
    };
    let folded = island.folded();
    if !folded
        && let Some([w, _]) = cx.layout_size("screen-island")
        && w > ISLAND + 1.0
    {
        island.unfolded_width.set(w.clamp(ISLAND, WIDTH));
    }
    if island.active_card().is_some()
        && let Some([_, h]) = cx.layout_size("screen-island-card")
        && h > 40.0
    {
        island.measured_card_h.set(h);
    }
    let viewport = [
        island.size.0.max(WIN_W),
        island.size.1.max(ISLAND + 2.0 * PAD),
    ];
    crate::art::observe(&island.view, cx.is_reduced_motion(), viewport);
    crate::art::sharpness(&island.view, cx.env().scale);
    let k = crate::theme::with_system(&island.view, cx.system_dark());
    let tapping = island.tap_until.is_some_and(|until| Instant::now() < until);
    let screen = super::edge::screen();
    let card = island
        .active_card()
        .map(|(item, idx, total)| (item, idx, total, &island.card_draft));
    let pose = Pose {
        news: island
            .news
            .as_ref()
            .map(|banner| (&banner.notice, banner.danger)),
        feedback: island.feedback.as_ref().map(|(msg, _)| msg.as_str()),
        card,
        open: island.open,
        folded,
        pill_hovered: island.hover[0],
        over: island.over,
        asking: island.asking.as_deref(),
        calm: cx.is_reduced_motion(),
        pressing: island.pressing && !island.dragged(),
        tapping,
        shift: island.horizontal_shift(screen),
        pill_width: island.current_pill_width(),
    };
    draw::<Island>(&island.view, &k, shown, pose)
}

fn anchored_row(t: f32, child: El) -> El {
    let mut r = row().w_full().px(EDGE_GAP);
    if t > 0.001 {
        r = r.child(rune::el().grow(t).min_w(0.0).a11y_hidden());
    }
    r = r.child(child);
    if 1.0 - t > 0.001 {
        r = r.child(rune::el().grow(1.0 - t).min_w(0.0).a11y_hidden());
    }
    r
}

/// The bubble or the island, the news under its title and the switcher's list when open. `S`
/// is the state of the window drawing it, which the face's own animation wakes: the island's,
/// or a scene's.
fn draw<S: 'static>(view: &State, k: &rune_kit::Kit, shown: &Shown, pose: Pose) -> El {
    use rune::AnimExt;
    let Pose {
        news,
        feedback,
        card,
        open,
        folded,
        pill_hovered,
        over,
        asking,
        calm,
        pressing,
        tapping,
        shift,
        pill_width,
    } = pose;
    let fade = |e: El| {
        if calm {
            e.transition(rune::Transition::none())
        } else {
            e.transition(rune::Transition::opacity())
        }
    };
    let morph = if calm { rune::Spring::NONE } else { MORPH };
    let picker = !shown.choices.is_empty();
    let has_cards = !shown.actions.is_empty();
    let custom_emoji = shown.bot["avatar_emoji"]
        .as_str()
        .is_some_and(|emoji| !emoji.is_empty() && emoji != "🤖")
        && !shown.bot["members"].is_array();
    let avatar = if !folded && custom_emoji {
        crate::theme::raise_on(k, rune::el(), crate::theme::face_fill(k))
            .size(28.0, 28.0)
            .radius(crate::theme::radius::MD)
            .center()
            .child(crate::art::island_avatar::<S>(
                view, &shown.bot, 24.0, k.dark,
            ))
    } else {
        crate::art::island_avatar::<S>(view, &shown.bot, FACE, k.dark)
    };
    // The shown Bot at work dances as it does in the Bot list; the cat naps, as there.
    let avatar = if working(&shown.bot) && !calm && shown.bot["avatar_shape"] != "shape_13" {
        crate::view::sidebar::dance(avatar, FACE)
    } else {
        avatar
    };
    // Folded, the words fold to nothing beside the face, gone before the shape closes; they
    // come back once it has begun to open, riding its edge.
    let words = crate::view::conversation::island_words(
        k,
        &shown.title,
        &shown.subtitle,
        picker,
        shown.other_pending,
    )
    .key("screen-island-words")
    .opacity(if folded { 0.0 } else { 1.0 })
    .opacity_motion(if folded || calm {
        rune::Anim::from(rune::Spring::NONE)
    } else {
        rune::tok::motion::SETTLE.delay(0.08)
    });
    let words_cap = if shown.status.is_some() {
        WORDS_BUSY
    } else {
        WORDS_OPEN
    };
    let words = if folded {
        words.w(0.0).a11y_hidden()
    } else {
        words.pl(8.0).max_w(words_cap)
    };
    // The face sits the same 6 points inside the bubble and inside the island's end.
    let rim = (ISLAND - FACE) / 2.0;
    let face = row()
        .key("screen-island-face")
        .shrink()
        .min_w(0.0)
        .min_h(if folded { ISLAND } else { FACE })
        .pl(if folded { rim } else { 2.0 })
        .pr(if folded { rim } else { 5.0 })
        .center_y()
        .radius(crate::theme::radius::PILL)
        .child(
            rune::el()
                .size(FACE, FACE)
                .center()
                .child(avatar)
                .a11y_hidden(),
        )
        .child(words)
        .role("button")
        .label(shown.title.clone())
        .description(tr(if picker {
            "切换对话"
        } else {
            "打开 Genmubot"
        }))
        .expanded(open)
        .focusable(true)
        .focus_halo(k, crate::theme::radius::PILL)
        .hover_group()
        .hover(crate::theme::hover_fill(k))
        .press(k.c.pressed)
        .on_drag(drag)
        .on_press(|island: &mut Island, tx: &mut rune::Tx| {
            island.press();
            tx.wake_after(Duration::ZERO);
        });
    let top = row()
        .min_h(ISLAND)
        .max_w(WIDTH)
        .min_w(0.0)
        .pl(if folded { 0.0 } else { rim - 2.0 })
        .pr(if folded { 0.0 } else { 12.0 })
        .gap(6.0)
        .center_y()
        .child(face)
        .children(
            shown
                .status
                .as_ref()
                .filter(|_| !folded)
                .map(|status| fade(status_key(k, status, has_cards, calm))),
        );
    let sub_strip = if let Some(msg) = feedback {
        let ok = crate::theme::status(k.dark, crate::theme::Kind::Success);
        Some(fade(
            row()
                .key("screen-island-feedback")
                .h(NEWS - 4.0)
                .mb(4.0)
                .mx(5.0)
                .px(10.0)
                .gap(6.0)
                .center_y()
                .max_w(WIDTH - 10.0)
                .radius(crate::theme::radius::PILL)
                .fill(ok.surface)
                .child(rune::icon(&icons::CHECK, 13.0).color(ok.ink).a11y_hidden())
                .child(
                    text(msg.to_owned())
                        .font(font(k, 12.0, 600.0))
                        .color(ok.ink)
                        .max_lines(1)
                        .min_w(0.0)
                        .shrink()
                        .truncate(),
                ),
        ))
    } else {
        news.map(|(notice, is_danger)| {
            let body = if notice.body.is_empty() {
                tr("有新回复")
            } else {
                notice.body.clone()
            };
            let target = notice.target.clone();
            let danger_status = crate::theme::status(k.dark, crate::theme::Kind::Danger);
            let dismiss_btn = pill_hovered.then(|| {
                row()
                    .key("screen-island-news-dismiss")
                    .role("button")
                    .label(tr("关闭"))
                    .size(20.0, 20.0)
                    .center()
                    .radius(crate::theme::radius::PILL)
                    .hover(crate::theme::hover_fill(k))
                    .press(k.c.pressed)
                    .child(
                        rune::icon(&icons::X, 13.0)
                            .color(k.c.text_weak)
                            .a11y_hidden(),
                    )
                    .on_press(|island: &mut Island, tx: &mut rune::Tx| {
                        island.dismiss_news();
                        tx.wake_after(Duration::ZERO);
                    })
            });
            fade(
                row()
                    .key("screen-island-news")
                    .role("button")
                    .label(format!("{} · {body}", notice.title))
                    .focusable(true)
                    .focus_halo(k, crate::theme::radius::PILL)
                    .h(NEWS - 4.0)
                    .mb(4.0)
                    .mx(5.0)
                    .px(10.0)
                    .gap(6.0)
                    .center_y()
                    .max_w(WIDTH - 10.0)
                    .radius(crate::theme::radius::PILL)
                    .hover(crate::theme::hover_fill(k))
                    .press(k.c.pressed)
                    .children(is_danger.then(|| {
                        rune::el()
                            .size(6.0, 6.0)
                            .radius(crate::theme::radius::PILL)
                            .fill(danger_status.fill)
                            .a11y_hidden()
                    }))
                    .child(
                        text(notice.title.clone())
                            .font(font(k, 13.0, 600.0))
                            .color(if is_danger {
                                danger_status.ink
                            } else {
                                k.c.text_base
                            })
                            .max_lines(1)
                            .max_w(140.0)
                            .truncate(),
                    )
                    .child(
                        text(body)
                            .font(font(k, 13.0, 400.0))
                            .color(k.c.text_weak)
                            .max_lines(1)
                            .min_w(0.0)
                            .grow(1.0)
                            .shrink()
                            .truncate(),
                    )
                    .children(dismiss_btn)
                    .on_drag(drag)
                    .on_press(move |island: &mut Island, tx: &mut rune::Tx| {
                        island.go(target.clone());
                        tx.wake_after(Duration::ZERO);
                    }),
            )
        })
    };
    // One shape for both: its size springs between the bubble's and the island's, and what
    // it holds is cut to it meanwhile.
    let pill = surface_shell(
        "screen-island",
        col()
            .clip_rounded(ISLAND / 2.0)
            .child(top)
            .children(sub_strip),
        view,
        k,
        ISLAND / 2.0,
        Some(morph),
    )
    .hit()
    .on_drag(drag)
    .on_pointer_move_local(|island: &mut Island, point, tx| {
        crate::art::pointer(
            &island.view,
            Some([point.window_x, point.window_y]),
            island.pressing,
        );
        tx.wake_after(Duration::ZERO);
        tx.live_only();
    })
    .on_hover_change(|island: &mut Island, inside, tx| {
        island.hover[0] = inside;
        crate::art::hover_control(&island.view, "island", inside);
        if !inside {
            crate::art::pointer(&island.view, None, false);
        }
        tx.wake_after(Duration::ZERO);
    });
    let pop_scale = 1.0 + (8.0 / pill_width.max(ISLAND)).min(0.04);
    let tap_scale = if calm {
        1.0
    } else if pressing {
        0.95
    } else if tapping {
        pop_scale
    } else {
        1.0
    };
    let pill_stage = col()
        .key("screen-island-stage")
        .scale(tap_scale)
        .scale_motion(morph)
        .child(pill);
    let list_width = if asking.is_some() { ASKING } else { LIST };
    let list = open.then(|| {
        let rows = (0..rows(shown)).map(|i| list_row(k, shown, i, over == Some(i), asking));
        let footer = list_footer(k, shown.can_new_thread);
        surface_shell(
            "screen-island-list",
            col()
                .role("menu")
                .label(tr("切换对话"))
                .w(list_width)
                .px(4.0)
                .py(4.0)
                .children(rows)
                .child(crate::theme::hairline(k).my(3.0))
                .child(footer),
            view,
            k,
            crate::theme::radius::LG,
            None,
        )
        .transition(rune::Transition::none())
        .hit()
        .on_hover_change(|island: &mut Island, inside, _| island.hover[1] = inside)
    });
    let shown_bot_id = shown.bot["id"].as_str().unwrap_or("");
    let action_card = (!open)
        .then(|| {
            card.map(|(item, idx, total, draft)| {
                cards::draw_card(view, k, shown_bot_id, item, idx, total, draft, WIDTH)
            })
        })
        .flatten();
    let pill_t = horizontal_anchor(shift, pill_width);
    let list_t = horizontal_anchor(shift, list_width);
    let card_t = horizontal_anchor(shift, WIDTH);
    col()
        .w_full()
        .items_start()
        .pt(PAD)
        .gap(GAP)
        .child(anchored_row(pill_t, pill_stage))
        .children(list.map(|list| fade(anchored_row(list_t, list))))
        .children(action_card.map(|card| fade(anchored_row(card_t, card))))
}

fn list_footer(k: &rune_kit::Kit, can_new_thread: bool) -> El {
    let quick = |key: &'static str, icon: &'static rune::Icon, label: String| {
        row()
            .key(key)
            .role("button")
            .label(label.clone())
            .focusable(true)
            .focus_halo(k, crate::theme::radius::MD)
            .h(24.0)
            .px(8.0)
            .gap(5.0)
            .min_w(0.0)
            .shrink()
            .center_y()
            .radius(crate::theme::radius::MD)
            .hover(crate::theme::hover_fill(k))
            .press(k.c.pressed)
            .child(rune::icon(icon, 13.0).color(k.c.text_weak).a11y_hidden())
            .child(
                text(label)
                    .font(font(k, 12.0, 500.0))
                    .color(k.c.text_weak)
                    .max_lines(1)
                    .min_w(0.0)
                    .shrink()
                    .truncate(),
            )
    };
    row()
        .w_full()
        .h(LIST_FOOTER - 6.0)
        .gap(4.0)
        .center_y()
        .children(can_new_thread.then(|| {
            quick("screen-island-new-thread", &icons::PLUS, tr("新建对话")).on_press(
                |island: &mut Island, tx: &mut rune::Tx| {
                    island.new_thread();
                    tx.wake_after(Duration::ZERO);
                },
            )
        }))
        .child(rune::el().grow(1.0).min_w(0.0).a11y_hidden())
        .child(
            quick("screen-island-open-main", &icons::MAXIMIZE2, tr("打开窗口")).on_press(
                |island: &mut Island, tx: &mut rune::Tx| {
                    island.open_window();
                    tx.wake_after(Duration::ZERO);
                },
            ),
        )
}

/// A conversation in the switcher's list, which a press opens. Under the pointer it is lit and
/// shows its trash key; that pressed, it asks in place whether to close the conversation.
fn list_row(k: &rune_kit::Kit, shown: &Shown, i: usize, over: bool, asking: Option<&str>) -> El {
    let (target, title) = &shown.choices[i];
    let active = *target == shown.thread;
    let pending = shown.choice_pending.get(i).copied().unwrap_or(0);
    let closing = target.clone().filter(|id| shown.deletable.contains(id));
    let row = row()
        .key(format!("screen-island-row-{i}"))
        .h(ROW)
        .pl(10.0)
        .pr(4.0)
        .center_y()
        .radius(crate::theme::radius::MD)
        .on_hover_change(move |island: &mut Island, inside, _| {
            if inside {
                island.over = Some(i);
            } else if island.over == Some(i) {
                island.over = None;
            }
        });
    if let Some(id) = closing.clone().filter(|id| asking == Some(id.as_str())) {
        return ask_row(k, row, id);
    }
    let (target, ask) = (target.clone(), closing.clone());
    row.role("menuitemradio")
        .label(title.clone())
        .focusable(true)
        .focus_halo(k, crate::theme::radius::MD)
        .gap(8.0)
        .fill(if over {
            crate::theme::hover_fill(k)
        } else {
            rune::Color::TRANSPARENT
        })
        .press(k.c.pressed)
        .child(rune::el().size(14.0, 14.0).children(active.then(|| {
            rune::icon(&icons::CHECK, 14.0)
                .color(k.c.text_accent)
                .a11y_hidden()
        })))
        .child(
            text(title.clone())
                .font(font(k, 13.0, if active { 600.0 } else { 400.0 }))
                .color(k.c.text_base)
                .max_lines(1)
                .min_w(0.0)
                .grow(1.0)
                .shrink()
                .truncate(),
        )
        .children((pending > 0 && !(over && closing.is_some())).then(|| {
            crate::view::badge::badge(
                genmubot_client_core::i18n::t("待批 {0}", &[&pending.to_string()]),
                crate::view::badge::Tone::Warning,
                k,
            )
            .key(format!("screen-island-row-pending-{i}"))
        }))
        .children(closing.filter(|_| over).map(|id| trash_key(k, id)))
        // From the keyboard, where no pointer shows the trash key.
        .on_key(move |island: &mut Island, event, _| {
            let delete = matches!(event.key, rune::Key::Delete | rune::Key::Backspace);
            if delete && ask.is_some() {
                island.asking = ask.clone();
            }
            delete && ask.is_some()
        })
        .on_press(move |island: &mut Island| island.choose(target.clone()))
}

/// The key at the end of the list's row under the pointer: asks whether to close it.
fn trash_key(k: &rune_kit::Kit, id: String) -> El {
    let danger = crate::theme::status(k.dark, crate::theme::Kind::Danger);
    row()
        .key("screen-island-trash")
        .role("button")
        .label(tr("删除"))
        .size(24.0, 24.0)
        .center()
        .radius(crate::theme::radius::PILL)
        .hover_group()
        .hover(danger.fill.alpha(0.14))
        .press(k.c.pressed)
        .child(
            rune::icon(&icons::TRASH_2, 14.0)
                .color(k.c.text_weak)
                .group_color(danger.text)
                .a11y_hidden(),
        )
        .on_press(move |island: &mut Island| island.asking = Some(id.clone()))
}

fn ask_row(k: &rune_kit::Kit, row: El, id: String) -> El {
    let danger = crate::theme::status(k.dark, crate::theme::Kind::Danger);
    let key = |name: &str, words: String, ink: rune::Color, fill: rune::Color| {
        rune::row()
            .key(name)
            .role("button")
            .label(words.clone())
            .focusable(true)
            .focus_halo(k, crate::theme::radius::PILL)
            .h(24.0)
            .px(10.0)
            .center_y()
            .radius(crate::theme::radius::PILL)
            .fill(fill)
            .hover(crate::theme::hover_fill(k))
            .press(k.c.pressed)
            .child(
                text(words)
                    .font(font(k, 12.0, 600.0))
                    .color(ink)
                    .max_lines(1),
            )
    };
    row.gap(6.0)
        .fill(danger.fill.alpha(0.1))
        .child(
            text(tr("删除这个对话？"))
                .font(font(k, 13.0, 600.0))
                .color(danger.text)
                .max_lines(1)
                .min_w(0.0)
                .grow(1.0)
                .shrink()
                .truncate(),
        )
        .child(
            key(
                "screen-island-ask-cancel",
                tr("取消"),
                k.c.text_base,
                rune::Color::TRANSPARENT,
            )
            .on_press(|island: &mut Island| island.asking = None),
        )
        .child(
            key(
                "screen-island-ask-delete",
                tr("删除"),
                rune::Color::WHITE,
                danger.fill,
            )
            .on_press(move |island: &mut Island| island.delete(id.clone())),
        )
}

/// The island as its window draws it where the system has no glass to give, at the top of a
/// screen in the window's colour, for the `screen-island` scenes, by `pose`: the bubble
/// (`idle`), unfolded by a click (`open`), `working`, `waiting`, news under the title
/// (`news`), the switcher's list with a row under the pointer (`list`) and that row asking
/// (`delete`).
#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn scene(s: &State, k: &rune_kit::Kit, pose: &str) -> El {
    let Some(shown) = shown(s) else {
        return rune::el();
    };
    let news = Notice {
        id: String::new(),
        title: "Codex".into(),
        body: tr("有新回复"),
        target: Target {
            bot: String::new(),
            tab: None,
        },
    };
    let last = shown.choices.len().saturating_sub(1);
    let draft = cards::CardDraft::default();
    let scene_card = matches!(pose, "question" | "approval")
        .then(|| {
            shown
                .actions
                .first()
                .map(|item| (item, 0, shown.actions.len(), &draft))
        })
        .flatten();
    let pose = Pose {
        news: (pose == "news").then_some((&news, false)),
        feedback: None,
        card: scene_card,
        open: matches!(pose, "list" | "delete"),
        folded: pose == "idle",
        pill_hovered: false,
        over: (pose == "list").then_some(last),
        asking: shown
            .choices
            .get(last)
            .and_then(|(thread, _)| thread.as_deref())
            .filter(|_| pose == "delete"),
        calm: false,
        pressing: false,
        tapping: false,
        shift: 0.0,
        pill_width: if pose == "idle" { ISLAND } else { WIDTH },
    };
    draw::<State>(s, k, &shown, pose)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn state() -> State {
        State {
            ready: true,
            bots: vec![
                json!({"id":"alpha","name":"小助手","provider":"codex"}),
                json!({"id":"beta","name":"翻译"}),
            ],
            selected: Some("alpha".into()),
            threads: vec![json!({"id":"t1","title":"本周计划"})],
            ..State::default()
        }
    }

    #[test]
    fn the_island_says_the_most_pressing_thing_and_nothing_at_rest() {
        let mut s = state();
        assert_eq!(status(&s), None);
        s.bots[1]["working"] = json!(true);
        assert!(matches!(
            status(&s),
            Some(Status::Working { count: 1, bot, line, nap: false })
                if bot == "beta" && !line.is_empty()
        ));
        s.bots[0]["pending_actions"] = json!(2);
        assert_eq!(
            status(&s),
            Some(Status::Waiting {
                count: 2,
                bot: "alpha".into()
            })
        );
        s.ready = false;
        assert_eq!(status(&s), Some(Status::Offline));
    }

    #[test]
    fn the_island_shows_the_open_conversation_while_switched_on() {
        let mut s = state();
        assert!(wanted(&s).is_none(), "off until the switch is read");
        s.screen_island = true;
        // Non-developer mode keeps the subtitle clean without the engine suffix.
        let shown = wanted(&s).unwrap();
        assert_eq!(shown.subtitle, "小助手");
        assert_eq!(shown.choices.len(), 2, "主对话 and 本周计划");
        // Developer mode surfaces the engine name alongside the Bot name.
        s.developer = true;
        assert_eq!(wanted(&s).unwrap().subtitle, "小助手 · Codex");
        s.selected = None;
        assert!(wanted(&s).is_none());
    }

    /// The switch is this computer's, kept as the side usage bar's is, on by default; while the
    /// island is up, the chat's header is told it left.
    #[test]
    fn the_switch_is_kept_on_this_computer_and_moves_the_island_out() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let main = app.handle();
        let mut bar = install(&mut app, main.clone(), dir.path());
        let mut s = state();
        assert!(bar.sync(&mut s));
        assert!(s.screen_island && s.screen_island_out, "on by default");
        s.screen_island = false;
        assert!(bar.sync(&mut s));
        assert!(!s.screen_island_out);
        let kept = std::fs::read_to_string(dir.path().join("screen-island")).unwrap();
        assert_eq!(kept, "off");
        let mut again = install(&mut app, main, dir.path());
        let mut fresh = state();
        fresh.screen_island = true;
        again.sync(&mut fresh);
        assert!(!fresh.screen_island, "a restart reads the off back");
    }

    #[test]
    fn the_window_grows_for_the_news_and_the_list_and_a_lone_conversation_opens_genmubot() {
        let app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let mut island = Island::new(app.handle(), (0.0, 0.0), PathBuf::new());
        let mut s = state();
        s.screen_island = true;
        island.shown = wanted(&s);
        island.folded = false;
        let rest = island.height();
        assert_eq!(rest, ISLAND + NEWS + 2.0 * PAD, "the news' room is kept");
        island.press();
        assert!(island.open);
        assert_eq!(island.height(), rest + GAP + 2.0 * ROW + LIST_FOOTER + 8.0);
        island.press();
        assert!(!island.open);
        island.news = Some(NewsBanner::new(
            Notice {
                id: String::new(),
                title: "翻译".into(),
                body: String::new(),
                target: Target {
                    bot: "beta".into(),
                    tab: None,
                },
            },
            false,
        ));
        assert_eq!(island.height(), rest);
        // News folds back after its time.
        island.news.as_mut().unwrap().expires = Instant::now()
            .checked_sub(Duration::from_millis(1))
            .unwrap();
        let mut rt = rune::Runtime::new(
            island,
            view,
            (WIDTH + 2.0 * PAD, rest),
            rune::Env::new(false, 1.0),
        );
        rt.update(|island, tx| {
            assert!(tick(island, 0.0, tx));
            assert!(island.news.is_none());
            // One conversation: no list, a click brings Genmubot forward instead.
            island.shown.as_mut().unwrap().choices.clear();
            island.press();
            assert!(!island.open);
        });
    }

    #[test]
    fn the_island_draws_its_title_status_news_and_list() {
        fn draw_scene(s: &State, _: &mut Cx<State>) -> El {
            let k = crate::theme::with_system(s, false);
            scene(s, &k, s.panel.as_deref().unwrap())
        }
        for pose in ["idle", "open", "news", "list", "delete"] {
            let mut s = state();
            s.bots[1]["working"] = json!(pose != "idle");
            s.panel = Some(pose.into());
            let mut rt = rune::Runtime::new(
                s,
                draw_scene,
                (WIDTH + 2.0 * PAD, 300.0),
                rune::Env::new(false, 1.0),
            );
            rt.frame(0.0);
            let has = |key: &str| rt.elements().iter().any(|e| e.key.as_deref() == Some(key));
            assert!(has("screen-island"));
            assert_eq!(has("screen-island-status"), pose != "idle");
            assert_eq!(has("screen-island-news"), pose == "news");
            assert_eq!(
                has("screen-island-list"),
                pose == "list" || pose == "delete"
            );
            // The row under the pointer shows its trash key; pressed, the row asks instead.
            assert_eq!(has("screen-island-trash"), pose == "list");
            assert_eq!(has("screen-island-ask-delete"), pose == "delete");
            // The bubble is the island's own height across, and the island wider.
            let wide = rt.presented("screen-island").unwrap().0[2];
            assert_eq!(wide == ISLAND, pose == "idle", "{pose}: {wide}");
        }
    }

    /// Idle, the island is its Bot's face in a bubble; a click unfolds it, and
    /// it folds back a while after the pointer leaves. Work unfolds it on its own.
    #[test]
    fn the_idle_island_is_a_bubble_until_a_click_or_work_unfolds_it() {
        let app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let mut island = Island::new(app.handle(), (0.0, 0.0), PathBuf::new());
        let mut s = state();
        s.screen_island = true;
        island.apply_shown(wanted(&s).unwrap());
        assert!(island.folded(), "nothing to say: the face alone");
        let mut rt = rune::Runtime::new(
            island,
            view,
            (WIDTH + 2.0 * PAD, 300.0),
            rune::Env::new(false, 1.0),
        );
        let past = || Instant::now().checked_sub(FOLD_AFTER);
        let wide = |rt: &rune::Runtime<Island>| rt.presented("screen-island").unwrap().0[2];
        rt.frame(0.0);
        assert_eq!(wide(&rt), ISLAND, "a bubble as wide as the island is tall");
        // A click unfolds it, the one shape widening on its spring rather than jumping.
        rt.update(|island, _| island.press());
        rt.frame(0.0);
        rt.frame(0.1);
        let part = wide(&rt);
        if super::super::anywhere::glassy(&s) {
            let veil = rt
                .presented("screen-island-veil")
                .expect("flow island veil must animate with outer shell")
                .0[2];
            assert!(
                (veil - part).abs() < 0.5,
                "mid-spring veil width ({veil}) must match outer shell ({part})"
            );
        }
        rt.settle_all();
        rt.frame(0.0);
        assert!(ISLAND < part && part < wide(&rt), "{part}");
        rt.update(|island, tx| {
            // It opens nothing yet; the pointer on it holds it open.
            assert!(!island.folded() && !island.open);
            island.hover[0] = true;
            island.rest = past();
            assert!(!tick(island, 0.0, tx));
            assert!(!island.folded() && island.rest.is_none());
            // The pointer gone, it waits, then folds.
            island.hover[0] = false;
            assert!(!tick(island, 0.0, tx));
            assert!(!island.folded() && island.rest.is_some());
            island.rest = past();
            assert!(tick(island, 0.0, tx));
            assert!(island.folded());

            // A Bot at work unfolds it without a click, for as long as it works.
            s.bots[0]["working"] = json!(true);
            island.apply_shown(wanted(&s).unwrap());
            assert!(!island.folded());
            island.rest = past();
            tick(island, 0.0, tx);
            assert!(!island.folded() && island.rest.is_none());
            // The work over, it settles back after the same wait.
            s.bots[0]["working"] = json!(false);
            island.apply_shown(wanted(&s).unwrap());
            tick(island, 0.0, tx);
            assert!(!island.folded(), "not at once");
            island.rest = past();
            assert!(tick(island, 0.0, tx));
            assert!(island.folded());
        });
    }

    /// The list closes a conversation. The trash key asks in its row; Delete
    /// there sends the window's own close, for a conversation the window would let go.
    #[test]
    fn a_row_asks_before_the_window_s_own_close_is_sent() {
        let app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let mut island = Island::new(app.handle(), (0.0, 0.0), PathBuf::new());
        let mut s = state();
        s.screen_island = true;
        let shown = wanted(&s).unwrap();
        assert_eq!(shown.deletable, ["t1"], "never 主对话");
        island.apply_shown(shown);
        island.folded = false;
        island.press();
        let mut rt = rune::Runtime::new(
            island,
            view,
            (WIDTH + 2.0 * PAD, 300.0),
            rune::Env::new(false, 1.0),
        );
        let has = |rt: &rune::Runtime<Island>, key: &str| rt.find(key).is_some();
        let point = |rt: &mut rune::Runtime<Island>, key: &str, click: bool| {
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
            rt.pointer_move(x, y);
            if click {
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
            }
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
        };
        rt.frame(0.0);
        assert!(!has(&rt, "screen-island-trash"), "only under the pointer");
        point(&mut rt, "screen-island-row-0", false);
        assert!(!has(&rt, "screen-island-trash"), "主对话 has none");
        point(&mut rt, "screen-island-row-1", false);
        point(&mut rt, "screen-island-trash", true);
        assert!(rt.state.open && rt.state.asking.as_deref() == Some("t1"));
        assert!(has(&rt, "screen-island-ask-delete") && !has(&rt, "screen-island-trash"));
        point(&mut rt, "screen-island-ask-cancel", true);
        assert!(rt.state.asking.is_none() && !has(&rt, "screen-island-ask-delete"));
        point(&mut rt, "screen-island-trash", true);
        point(&mut rt, "screen-island-ask-delete", true);
        assert!(
            rt.state.asking.is_none() && rt.state.open,
            "sent, and the list stays open"
        );

        // What Delete sends, in the window: its confirmed close of that conversation, open or not.
        use crate::view::conversation::close_asked;
        s.fixture = true;
        close_asked(&mut s, "");
        close_asked(&mut s, crate::composition::SHARED_CHAT_THREAD);
        assert!(s.actions.is_empty(), "主对话 is never closed");
        close_asked(&mut s, "t1");
        assert!(matches!(
            s.actions.pop(),
            Some(crate::model::Action::CloseThread { target, confirmed: true })
                if target.bot == "alpha" && target.thread == "t1"
        ));
        // As in the window, nothing closes while the open conversation is replying.
        s.running = true;
        close_asked(&mut s, "t1");
        assert!(s.actions.is_empty());
        assert!(wanted(&s).unwrap().deletable.is_empty());
    }

    #[test]
    fn wanted_hides_during_onboarding_recovery_update_and_fatal_and_tracks_language() {
        let mut s = state();
        s.screen_island = true;
        let zh = wanted(&s).expect("shown in normal desktop state");
        assert_eq!(zh.language, "zh");
        s.language = "en".into();
        let en = wanted(&s).expect("still shown after language switch");
        assert!(zh != en, "language change must invalidate cached Shown");

        let mut onboarding = state();
        onboarding.screen_island = true;
        onboarding.onboarding = crate::onboarding::Onboarding::desktop();
        assert!(wanted(&onboarding).is_none());

        let mut recovering = state();
        recovering.screen_island = true;
        recovering.recovering_account = true;
        assert!(wanted(&recovering).is_none());

        let mut updating = state();
        updating.screen_island = true;
        updating.startup_update = true;
        assert!(wanted(&updating).is_none());

        let mut fatal = state();
        fatal.screen_island = true;
        fatal.fatal = Some("outdated".into());
        assert!(wanted(&fatal).is_none());
    }

    #[test]
    fn room_avatar_populates_member_bots_and_portrait_context() {
        let app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let mut island = Island::new(app.handle(), (0.0, 0.0), PathBuf::new());
        let mut s = State {
            ready: true,
            screen_island: true,
            bots: vec![
                json!({"id":"room-1","name":"项目群","members":["m1","m2"]}),
                json!({"id":"m1","name":"甲","avatar_emoji":"🦊"}),
                json!({"id":"m2","name":"乙","avatar_emoji":"🐙"}),
                json!({"id":"other","name":"丙","avatar_emoji":"🦉"}),
            ],
            selected: Some("room-1".into()),
            thread: Some("t1".into()),
            threads: vec![json!({"id":"t1","title":"讨论","model":{"model":"claude-sonnet-4"}})],
            company_conversation_model: json!({"bot":"room-1","thread":"t1","available":true,"model":"gpt-5"}),
            ..State::default()
        };
        let shown = wanted(&s).expect("room should be shown");
        assert_eq!(
            shown.bots.len(),
            3,
            "room + 2 members (excluding unrelated bot)"
        );
        island.apply_shown(shown);
        assert_eq!(island.view.bots.len(), 3);
        assert_eq!(island.view.thread.as_deref(), Some("t1"));
        assert_eq!(island.view.threads.len(), 1);
        assert_eq!(island.view.company_conversation_model["model"], "gpt-5");

        // Rendering the island draws both member emojis in the room avatar mosaic.
        let mut rt = rune::Runtime::new(
            island,
            view,
            (WIDTH + 2.0 * PAD, 120.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(texts.iter().any(|t| t == "🦊"), "member 1 avatar rendered");
        assert!(texts.iter().any(|t| t == "🐙"), "member 2 avatar rendered");

        // Onboarding resets observer scope on Bar::sync and hides the island.
        let dir = tempfile::tempdir().unwrap();
        let mut bar_app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let bar_handle = bar_app.handle();
        let mut bar = install(&mut bar_app, bar_handle, dir.path());
        s.backend_session = Some(1);
        assert!(bar.sync(&mut s));
        assert!(s.screen_island_out);
        assert!(bar.scope.is_some());
        s.onboarding = crate::onboarding::Onboarding::desktop();
        assert!(bar.sync(&mut s));
        assert!(!s.screen_island_out);
        assert!(bar.scope.is_none());
    }

    #[test]
    fn closing_list_and_hiding_reset_hover_and_shrink_window() {
        let app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let mut island = Island::new(
            app.handle(),
            (WIDTH + 2.0 * PAD, ISLAND + 2.0 * PAD),
            PathBuf::new(),
        );
        let mut s = state();
        s.screen_island = true;
        island.apply_shown(wanted(&s).unwrap());
        island.folded = false;
        let rest = island.size;

        // Closing via press() resets hover[1].
        island.press();
        assert!(island.open);
        assert!(island.size.1 > rest.1);
        island.hover = [false, true];
        island.press();
        assert!(!island.open && !island.hover[1]);
        assert_eq!(island.size, rest);

        // Closing via choose() resets hover[1].
        island.press();
        island.hover = [false, true];
        island.choose(Some("t1".into()));
        assert!(!island.open && !island.hover[1]);

        // Emptying choices via apply_shown() resets hover[1].
        island.press();
        island.hover = [false, true];
        let mut one = wanted(&s).unwrap();
        one.choices.clear();
        island.apply_shown(one);
        assert!(!island.open && !island.hover[1]);

        // Hiding resets both hover slots, clears news, and shrinks size back to rest.
        island.apply_shown(wanted(&s).unwrap());
        island.press();
        island.hover = [true, true];
        island.news = Some(NewsBanner::new(
            Notice {
                id: String::new(),
                title: "翻译".into(),
                body: String::new(),
                target: Target {
                    bot: "beta".into(),
                    tab: None,
                },
            },
            false,
        ));
        island.place();
        assert!(island.size.1 > rest.1);
        island.hide(true);
        assert!(!island.open);
        assert_eq!(island.hover, [false; 2]);
        assert!(island.news.is_none());
        assert_eq!(island.size, rest);
    }

    #[test]
    fn reduced_motion_draws_status_news_and_list_without_opacity_transition() {
        let app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let mut island = Island::new(app.handle(), (WIDTH + 2.0 * PAD, 300.0), PathBuf::new());
        let mut s = state();
        s.screen_island = true;
        s.bots[1]["working"] = json!(true);
        island.apply_shown(wanted(&s).unwrap());
        let mut rt = rune::Runtime::new(
            island,
            view,
            (WIDTH + 2.0 * PAD, 300.0),
            rune::Env::new(false, 1.0),
        );
        rt.set_system_reduced_motion(true);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);

        rt.update(|island, _| {
            island.set_open(true);
            island.news = Some(NewsBanner::new(
                Notice {
                    id: String::new(),
                    title: "翻译".into(),
                    body: "完成了".into(),
                    target: Target {
                        bot: "beta".into(),
                        tab: None,
                    },
                },
                false,
            ));
        });
        rt.frame(0.0);
        for key in [
            "screen-island-status",
            "screen-island-news",
            "screen-island-list",
        ] {
            assert!(
                !rt.presented_pose(key).unwrap().moving(),
                "{key} must not animate under reduced motion"
            );
            assert_eq!(
                rt.presented(key).unwrap().1,
                1.0,
                "{key} must appear immediately at full opacity under reduced motion"
            );
        }
    }

    #[test]
    fn a_dragged_island_stays_on_the_screen_and_a_drag_is_no_press() {
        let size = (WIDTH + 2.0 * PAD, ISLAND + 2.0 * PAD);
        let screen = Some((1440.0, 900.0));
        let reach = max_shift(ISLAND);
        assert_eq!(keep_on([300.0, 500.0], size, screen), [300.0, 500.0]);
        assert_eq!(keep_on([-40.0, -10.0], size, screen), [-40.0, 0.0]);
        assert_eq!(keep_on([-500.0, -10.0], size, screen), [-reach, 0.0]);
        assert_eq!(
            keep_on([5000.0, 5000.0], size, screen),
            [1440.0 - size.0 + reach, 900.0 - size.1]
        );

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("screen-island-place");
        std::fs::write(&file, "120,640").unwrap();
        let app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let mut island = Island::new(app.handle(), size, file);
        assert_eq!(
            island.at,
            Some([120.0, 640.0]),
            "a restart reads the place back"
        );
        assert_eq!(island.origin(), [120.0, 640.0]);
        let mut s = state();
        s.screen_island = true;
        island.shown = wanted(&s);
        island.moved = 40.0;
        island.press();
        assert!(
            island.folded(),
            "the press that ended a drag unfolds nothing"
        );
        island.moved = 0.0;
        island.press();
        assert!(!island.folded() && !island.open);
        island.moved = 40.0;
        island.press();
        assert!(!island.open, "nor opens the list");
        island.moved = 0.0;
        island.press();
        assert!(island.open);
    }

    #[test]
    fn other_thread_pending_approvals_appear_on_the_screen_top_island() {
        let app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let mut island = Island::new(app.handle(), (WIDTH + 2.0 * PAD, 160.0), PathBuf::new());
        let mut s = state();
        s.screen_island = true;
        s.thread = None;
        s.threads = vec![json!({"id":"t1","title":"本周计划","pending_approvals":2})];
        let first = wanted(&s).expect("island shown");
        assert_eq!(first.other_pending, 2);

        // Changing another thread's approval count invalidates Shown so Bar::sync pushes it.
        s.threads[0]["pending_approvals"] = json!(3);
        let second = wanted(&s).expect("island shown");
        assert_eq!(second.other_pending, 3);
        assert!(first != second);

        island.apply_shown(first);
        island.folded = false;
        let mut rt = rune::Runtime::new(
            island,
            view,
            (WIDTH + 2.0 * PAD, 160.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(
            rt.find("thread-pending-badge").is_some(),
            "badge renders from Shown even with sparse island.view"
        );
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(texts.iter().any(|t| t == "待批 2"), "{texts:?}");
    }

    #[test]
    fn apply_shown_clears_stale_asking_and_over_on_bot_switch_and_state_change() {
        let app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let mut island = Island::new(app.handle(), (WIDTH + 2.0 * PAD, 300.0), PathBuf::new());
        let mut s = state();
        s.screen_island = true;
        island.apply_shown(wanted(&s).unwrap());
        island.folded = false;
        island.set_open(true);
        island.over = Some(1);
        island.asking = Some("t1".into());

        // Making the asking thread non-deletable clears asking while keeping the list open.
        s.running = true;
        island.apply_shown(wanted(&s).unwrap());
        assert!(island.open);
        assert!(island.asking.is_none());
        assert_eq!(island.over, Some(1), "unchanged choices keep hovered row");

        // Stopping the run does not resurrect the dismissed confirmation prompt.
        s.running = false;
        island.apply_shown(wanted(&s).unwrap());
        assert!(island.asking.is_none());

        // Changing choices clears over and drops asking for a vanished thread.
        island.asking = Some("t1".into());
        island.over = Some(1);
        s.threads = vec![json!({"id":"t2","title":"新对话"})];
        island.apply_shown(wanted(&s).unwrap());
        assert!(island.open);
        assert!(island.asking.is_none());
        assert!(island.over.is_none());

        // Switching to another bot (even with choices) closes the list and clears asking & over.
        island.asking = Some("t2".into());
        island.over = Some(1);
        s.selected = Some("beta".into());
        island.apply_shown(wanted(&s).unwrap());
        assert!(!island.open);
        assert!(island.asking.is_none());
        assert!(island.over.is_none());
    }

    #[test]
    fn working_island_stays_compact_even_with_long_conversation_title() {
        let app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let mut island = Island::new(app.handle(), (WIDTH + 2.0 * PAD, 160.0), PathBuf::new());
        let mut s = state();
        s.screen_island = true;
        s.thread = Some("t1".into());
        s.threads = vec![json!({
            "id": "t1",
            "title": "续接：你看得见github仓库吗而且后面还有很多很多很长的文字"
        })];
        s.bots[0]["working"] = json!(true);
        island.apply_shown(wanted(&s).unwrap());
        let mut rt = rune::Runtime::new(
            island,
            view,
            (WIDTH + 2.0 * PAD, 160.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);

        let pill = rt.presented("screen-island").unwrap().0;
        let words = rt.presented("screen-island-words").unwrap().0;
        let status = rt.presented("screen-island-status").unwrap().0;
        assert!(
            pill[2] <= WIDTH + 0.5,
            "working island must stay compact: width={} > {}",
            pill[2],
            WIDTH
        );
        assert!(
            words[2] <= WORDS_BUSY + 0.5,
            "working title column must cap width: width={} > {}",
            words[2],
            WORDS_BUSY
        );
        assert!(
            status[0] + status[2] <= pill[0] + pill[2] + 0.5,
            "status pill must stay inside island bounds: status={status:?} pill={pill:?}"
        );
    }

    #[test]
    fn island_paints_theme_surface_for_flow_solid_and_clay_even_with_native_materials() {
        for (mode, solid_hex, clay_hue, dark) in [
            ("flow", "#ffffff", "sky", false),
            ("flow", "#ffffff", "sky", true),
            ("solid", "#dad6cd", "sky", false),
            ("solid", "#10175f", "sky", true),
            ("clay", "#ffffff", "sakura", false),
        ] {
            let app = App::new(crate::app_spec::workbench(|_, _, _| false));
            let mut island = Island::new(app.handle(), (WIDTH + 2.0 * PAD, 160.0), PathBuf::new());
            let mut s = state();
            s.screen_island = true;
            s.glass_mode = mode.into();
            s.glass_solid = solid_hex.into();
            s.glass_clay = clay_hue.into();
            s.theme_mode = if dark { "dark" } else { "light" }.into();
            s.glass_tint = 20.0;
            s.bots[0]["working"] = json!(true);
            island.apply_shown(wanted(&s).unwrap());
            let mut rt = rune::Runtime::new(
                island,
                view,
                (WIDTH + 2.0 * PAD, 160.0),
                rune::Env::new(dark, 1.0),
            );
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);

            let elements = rt.elements();
            if mode == "flow" && super::super::anywhere::glassy(&s) {
                let shell = elements
                    .iter()
                    .find(|e| e.key.as_deref() == Some("screen-island"))
                    .expect("island shell present");
                assert_eq!(
                    shell.fill.a, 0.0,
                    "outer system_material shell must not rely on its own fill (Rune skips fill on native materials)"
                );
                let veils: Vec<_> = elements
                    .iter()
                    .filter(|e| e.key.as_deref() == Some("screen-island-veil"))
                    .collect();
                assert_eq!(
                    veils.len(),
                    1,
                    "flow island on macOS must paint a unique screen-island-veil backdrop"
                );
                assert!(
                    veils[0].fill.a >= 0.86,
                    "flow theme veil must stay readable over wallpaper: alpha={}",
                    veils[0].fill.a
                );
                let faces: Vec<_> = elements
                    .iter()
                    .filter(|e| e.key.as_deref() == Some("screen-island-face"))
                    .collect();
                assert_eq!(
                    faces.len(),
                    1,
                    "screen-island-face must uniquely identify the inner button without colliding with screen-island-veil"
                );
                assert_ne!(
                    veils[0].rect, faces[0].rect,
                    "veil backdrop and inner face button must be distinct elements"
                );
            } else {
                let shell = elements
                    .iter()
                    .find(|e| e.key.as_deref() == Some("screen-island"))
                    .expect("island shell present");
                assert_eq!(
                    shell.fill.a, 1.0,
                    "{mode}/{solid_hex} island must paint an opaque theme fill"
                );
                let expected = if mode == "clay" {
                    rune::Color::WHITE
                } else {
                    let k = crate::theme::with_system(&s, dark);
                    crate::theme::sheet(&s, &k)
                };
                assert_eq!(shell.fill, expected, "{mode}/{solid_hex} fill mismatch");
            }
            assert!(
                !rt.instances
                    .iter()
                    .any(|i| i.params[1] == rune::render::KIND_EFFECT),
                "overlay island must never emit uncomposited liquid effect slots"
            );
        }
    }

    #[test]
    fn folded_bubble_draws_custom_emoji_directly_and_list_uses_lg_radius() {
        let app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let mut island = Island::new(app.handle(), (WIDTH + 2.0 * PAD, 300.0), PathBuf::new());
        let mut s = state();
        s.screen_island = true;
        s.bots[0]["avatar_emoji"] = json!("🦊");
        island.apply_shown(wanted(&s).unwrap());
        island.folded = true;
        let mut rt = rune::Runtime::new(
            island,
            view,
            (WIDTH + 2.0 * PAD, 300.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        // No 28×28 square raised tile backing behind the custom emoji in the folded 44×44 bubble.
        assert!(
            !rt.elements()
                .iter()
                .any(|e| (e.rect[2] - 28.0).abs() < 0.5 && (e.rect[3] - 28.0).abs() < 0.5),
            "folded custom emoji must not draw a 28×28 square tile backing"
        );
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("🦊")),
            "custom emoji rendered directly"
        );

        // Open switcher list uses radius::LG (12.0), not bare 14.0.
        rt.update(|island, _| {
            island.folded = false;
            island.set_open(true);
        });
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let list_rect = rt.presented("screen-island-list").unwrap().0;
        let list_inst = rt
            .instances
            .iter()
            .find(|inst| {
                (inst.rect[0] - list_rect[0]).abs() < 0.5
                    && (inst.rect[1] - list_rect[1]).abs() < 0.5
                    && (inst.rect[2] - list_rect[2]).abs() < 0.5
                    && (inst.rect[3] - list_rect[3]).abs() < 0.5
            })
            .expect("screen-island-list instance");
        assert_eq!(list_inst.radii.map(f32::abs), [crate::theme::radius::LG; 4]);
    }

    #[test]
    fn single_thread_bot_does_not_open_island_picker_while_multi_thread_does() {
        let mut s = state();
        s.screen_island = true;
        s.threads.clear();
        let single = wanted(&s).expect("single-thread island shown");
        assert!(
            single.choices.is_empty(),
            "single-thread bot must keep island choices empty so click brings Genmubot forward"
        );

        s.threads = vec![json!({"id": "t2", "title": "第二段对话"})];
        let multi = wanted(&s).expect("multi-thread island shown");
        assert!(
            multi.choices.len() > 1,
            "multi-thread bot must populate island switcher choices"
        );
    }

    #[test]
    fn bot_avatar_animates_in_both_folded_and_unfolded_island_states() {
        for (shape, folded) in [
            ("shape_05", true),
            ("shape_05", false),
            ("shape_13", true),
            ("shape_13", false),
        ] {
            let app = App::new(crate::app_spec::workbench(|_, _, _| false));
            let mut island = Island::new(
                app.handle(),
                (WIN_W, ISLAND + NEWS + 2.0 * PAD),
                PathBuf::new(),
            );
            island.view.images = Some(rune::ImageCache::new(std::sync::Arc::new(|| {})));
            let mut s = state();
            s.screen_island = true;
            s.bots[0]["avatar_shape"] = json!(shape);
            island.apply_shown(wanted(&s).unwrap());
            island.folded = folded;
            let mut rt = rune::Runtime::new(
                island,
                view,
                (WIN_W, ISLAND + NEWS + 2.0 * PAD),
                rune::Env::new(false, 2.0),
            );
            for _ in 0..3 {
                rt.frame(0.0);
            }
            // First tick asks Rune's pick tree for visibility (`element_at_in_with::<Island>`).
            rt.update(|island, tx| {
                tick(island, 0.0, tx);
            });
            rt.frame(0.0);

            let track = rt
                .state
                .view
                .characters
                .track_for_test("island")
                .expect("island avatar must register a live character track");
            assert!(
                track.is_visible(),
                "shape={shape} folded={folded}: island character track must become visible"
            );

            // Advance the clock and confirm live animation channels actually move.
            let mut moved = false;
            let base_turn = track.turn.get();
            let base_sway = track.sway.get();
            let base_body = track.body_offset.get();
            let base_ears = [track.ear_turn[0].get(), track.ear_turn[1].get()];
            let base_eyes = [track.eyes[0].get(), track.eyes[1].get()];
            for step in 1..=90 {
                let t = step as f64 * 0.1;
                rt.update(|island, tx| {
                    tick(island, t, tx);
                });
                let diff = (track.turn.get() - base_turn).abs()
                    + (track.sway.get() - base_sway).abs()
                    + (track.body_offset.get()[1] - base_body[1]).abs()
                    + (track.ear_turn[0].get() - base_ears[0]).abs()
                    + (track.ear_turn[1].get() - base_ears[1]).abs()
                    + (track.eyes[0].get()[3] - base_eyes[0][3]).abs();
                if diff > 1e-3 {
                    moved = true;
                    break;
                }
            }
            assert!(
                moved,
                "shape={shape} folded={folded}: avatar animation must visibly advance in island overlay"
            );
        }
    }

    #[test]
    fn clicking_island_gives_press_scale_and_avatar_poke_feedback() {
        let app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let mut island = Island::new(
            app.handle(),
            (WIN_W, ISLAND + NEWS + 2.0 * PAD),
            PathBuf::new(),
        );
        island.view.images = Some(rune::ImageCache::new(std::sync::Arc::new(|| {})));
        let mut s = state();
        s.screen_island = true;
        s.bots[0]["avatar_shape"] = json!("shape_13");
        island.apply_shown(wanted(&s).unwrap());
        island.folded = true;
        let mut rt = rune::Runtime::new(
            island,
            view,
            (WIN_W, ISLAND + NEWS + 2.0 * PAD),
            rune::Env::new(false, 1.0),
        );
        for _ in 0..3 {
            rt.frame(0.0);
        }
        rt.update(|island, tx| {
            tick(island, 0.0, tx);
        });
        rt.frame(0.0);

        let track = rt
            .state
            .view
            .characters
            .track_for_test("island")
            .expect("cat island track");
        assert!(track.is_visible());

        // Pointer down compresses the shell stage (0.95) and widens the avatar's eyes/ears.
        let rest_w = rt.presented("screen-island-stage").unwrap().0[2];
        rt.update(|island, tx| {
            island.pressing = true;
            tick(island, 0.05, tx);
        });
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let pressed_w = rt.presented("screen-island-stage").unwrap().0[2];
        assert!(
            pressed_w < rest_w - 0.5,
            "pressing must shrink stage for tactile feedback: rest={rest_w} pressed={pressed_w}"
        );

        // Releasing as a click triggers tap_until pop AND pokes the avatar so it hops/perks ears.
        rt.update(|island, tx| {
            island.pressing = false;
            island.press();
            tick(island, 0.12, tx);
        });
        assert!(rt.state.tap_until.is_some());
        assert!(!rt.state.folded());
        rt.update(|island, tx| {
            tick(island, 0.22, tx);
        });
        let ear_pop = track.ear_turn[0].get().abs() + track.ear_turn[1].get().abs();
        let body_y = track.body_offset.get()[1].abs();
        assert!(
            ear_pop > 0.05 || body_y > 0.1,
            "clicking must poke the avatar with a visible ear/hop reaction: ear_pop={ear_pop} body_y={body_y}"
        );

        // After TAP_FEEDBACK expires, tick clears tap_until cleanly.
        rt.update(|island, tx| {
            island.tap_until = Instant::now().checked_sub(Duration::from_millis(1));
            assert!(tick(island, 0.6, tx));
            assert!(island.tap_until.is_none());
        });
    }

    #[test]
    fn island_drags_all_the_way_to_left_and_right_screen_edges_and_expands_inward() {
        let screen = Some((1440.0, 900.0));
        let size = (WIN_W, ISLAND + NEWS + 2.0 * PAD);
        let reach = max_shift(ISLAND);
        // Far-left drag: OS window stays at 0.0 while folded bubble reaches x = EDGE_GAP (6pt).
        let left_at = keep_on([-1000.0, 120.0], size, screen);
        assert_eq!(left_at, [-reach, 120.0]);
        assert_eq!(window_x(left_at[0], size.0, screen), 0.0);
        let left_shift = left_at[0] - window_x(left_at[0], size.0, screen);
        assert_eq!(horizontal_anchor(left_shift, ISLAND), 0.0);
        assert_eq!(horizontal_anchor(left_shift, WIDTH), 0.0);

        // Far-right drag: OS window stays at 1440 - WIN_W while folded bubble reaches x = 1440 - 6 - 44.
        let right_at = keep_on([5000.0, 120.0], size, screen);
        assert_eq!(right_at, [1440.0 - WIN_W + reach, 120.0]);
        assert_eq!(window_x(right_at[0], size.0, screen), 1440.0 - WIN_W);
        let right_shift = right_at[0] - window_x(right_at[0], size.0, screen);
        assert_eq!(horizontal_anchor(right_shift, ISLAND), 1.0);
        assert_eq!(horizontal_anchor(right_shift, WIDTH), 1.0);

        struct EdgeScene {
            view: State,
            shown: Shown,
            shift: f32,
            folded: bool,
            open: bool,
            pill_width: f32,
        }
        fn render_edge(scene: &EdgeScene, _: &mut Cx<EdgeScene>) -> El {
            let k = crate::theme::with_system(&scene.view, false);
            let pose = Pose {
                news: None,
                feedback: None,
                card: None,
                open: scene.open,
                folded: scene.folded,
                pill_hovered: false,
                over: None,
                asking: None,
                calm: true,
                pressing: false,
                tapping: false,
                shift: scene.shift,
                pill_width: scene.pill_width,
            };
            draw::<EdgeScene>(&scene.view, &k, &scene.shown, pose)
        }

        // Render folded and unfolded + list at both edges and verify exact layout bounds inside WIN_W.
        for (label, shift, expect_left_edge) in [("left", -reach, true), ("right", reach, false)] {
            let mut s = state();
            s.screen_island = true;
            let shown = wanted(&s).unwrap();

            // Folded bubble reaches within EDGE_GAP of the screen edge.
            let mut rt_f = rune::Runtime::new(
                EdgeScene {
                    view: state(),
                    shown: shown.clone(),
                    shift,
                    folded: true,
                    open: false,
                    pill_width: ISLAND,
                },
                render_edge,
                (WIN_W, 300.0),
                rune::Env::new(false, 1.0),
            );
            rt_f.frame(0.0);
            let bubble = rt_f.presented("screen-island").unwrap().0;
            if expect_left_edge {
                assert!(
                    (bubble[0] - EDGE_GAP).abs() < 0.5,
                    "{label} folded bubble must reach left edge ({EDGE_GAP}): {bubble:?}"
                );
            } else {
                assert!(
                    ((bubble[0] + bubble[2]) - (WIN_W - EDGE_GAP)).abs() < 0.5,
                    "{label} folded bubble must reach right edge ({}): {bubble:?}",
                    WIN_W - EDGE_GAP
                );
            }

            // Unfolded pill + open list stay 100% inside [EDGE_GAP, WIN_W - EDGE_GAP] and expand inward.
            let mut rt_o = rune::Runtime::new(
                EdgeScene {
                    view: state(),
                    shown,
                    shift,
                    folded: false,
                    open: true,
                    pill_width: WIDTH,
                },
                render_edge,
                (WIN_W, 300.0),
                rune::Env::new(false, 1.0),
            );
            rt_o.frame(0.0);
            let pill = rt_o.presented("screen-island").unwrap().0;
            let list = rt_o.presented("screen-island-list").unwrap().0;
            assert!(
                pill[0] >= EDGE_GAP - 0.5 && pill[0] + pill[2] <= WIN_W - EDGE_GAP + 0.5,
                "{label} unfolded pill must stay inside window: {pill:?}"
            );
            assert!(
                list[0] >= EDGE_GAP - 0.5 && list[0] + list[2] <= WIN_W - EDGE_GAP + 0.5,
                "{label} switcher list must stay inside window: {list:?}"
            );
            if expect_left_edge {
                assert!(
                    (pill[0] - EDGE_GAP).abs() < 0.5 && (list[0] - EDGE_GAP).abs() < 0.5,
                    "{label} unfolded pill and list must anchor to left edge: pill={pill:?} list={list:?}"
                );
            } else {
                assert!(
                    ((pill[0] + pill[2]) - (WIN_W - EDGE_GAP)).abs() < 0.5
                        && ((list[0] + list[2]) - (WIN_W - EDGE_GAP)).abs() < 0.5,
                    "{label} unfolded pill and list must anchor to right edge: pill={pill:?} list={list:?}"
                );
            }
        }
    }

    #[test]
    fn drag_preserves_micro_jitter_clicks_rejects_stale_grab_and_has_no_edge_dead_zone() {
        let screen = Some((1440.0, 900.0));
        let size = (WIN_W, ISLAND + NEWS + 2.0 * PAD);
        let app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let mut island = Island::new(app.handle(), size, PathBuf::new());
        let mut s = state();
        s.screen_island = true;
        island.apply_shown(wanted(&s).unwrap());
        island.folded = true;
        island.tap_until = Some(Instant::now() + TAP_FEEDBACK);

        // Micro-jitter around the pointer-down position must not accumulate past MOVED and swallow clicks.
        let mut tx = rune::Tx::default();
        drag_with(
            &mut island,
            rune::Phase::Down,
            false,
            Some([700.0, 50.0]),
            screen,
            &mut tx,
        );
        assert!(island.pressing);
        assert!(
            island.tap_until.is_none(),
            "pointer down must clear previous tap pop"
        );
        for p in [
            [700.8, 50.0],
            [699.4, 50.4],
            [700.7, 49.6],
            [699.5, 50.3],
            [700.6, 50.1],
            [700.2, 50.2],
        ] {
            drag_with(
                &mut island,
                rune::Phase::Move,
                false,
                Some(p),
                screen,
                &mut tx,
            );
        }
        drag_with(
            &mut island,
            rune::Phase::Up,
            false,
            Some([700.2, 50.2]),
            screen,
            &mut tx,
        );
        assert!(!island.dragged());
        assert!(island.at.is_none());
        island.press();
        assert!(!island.folded(), "micro-jitter click must still unfold");

        // A real drag suppresses the mouse-up press once, then resets so keyboard activation works.
        drag_with(
            &mut island,
            rune::Phase::Down,
            false,
            Some([700.0, 50.0]),
            screen,
            &mut tx,
        );
        drag_with(
            &mut island,
            rune::Phase::Move,
            false,
            Some([650.0, 80.0]),
            screen,
            &mut tx,
        );
        drag_with(
            &mut island,
            rune::Phase::Up,
            false,
            Some([650.0, 80.0]),
            screen,
            &mut tx,
        );
        let landed = island.at.expect("real drag must update island.at");
        assert!(island.dragged());
        island.press();
        assert!(!island.open, "drag mouse-up press must be suppressed");
        assert!(
            !island.dragged(),
            "drag suppression must reset once consumed"
        );
        island.press();
        assert!(island.open, "subsequent keyboard press must open list");

        // Phase::Down with pointer == None clears grab so a later Move never teleports using stale grab.
        drag_with(&mut island, rune::Phase::Down, false, None, screen, &mut tx);
        assert!(island.grab.is_none());
        drag_with(
            &mut island,
            rune::Phase::Move,
            false,
            Some([900.0, 400.0]),
            screen,
            &mut tx,
        );
        drag_with(
            &mut island,
            rune::Phase::Up,
            false,
            Some([900.0, 400.0]),
            screen,
            &mut tx,
        );
        assert_eq!(island.at, Some(landed));

        // Unfolded pill pinned at far-left edge drags inward immediately without dead-zone lag.
        island.open = false;
        island.folded = false;
        island.unfolded_width.set(300.0);
        island.at = Some([-max_shift(ISLAND), MARGIN]);
        drag_with(
            &mut island,
            rune::Phase::Down,
            false,
            Some([150.0, 50.0]),
            screen,
            &mut tx,
        );
        drag_with(
            &mut island,
            rune::Phase::Move,
            false,
            Some([160.0, 50.0]),
            screen,
            &mut tx,
        );
        let expected_x = -max_shift(300.0) + 10.0;
        let actual_x = island.at.unwrap()[0];
        assert!(
            (actual_x - expected_x).abs() < 0.5,
            "unfolded edge drag should move immediately: expected={expected_x} actual={actual_x}"
        );

        // Hiding resets drag/press/hover/pointer state cleanly.
        crate::art::hover_control(&island.view, "island", true);
        crate::art::pointer(&island.view, Some([160.0, 50.0]), true);
        island.hide(true);
        assert!(island.hidden);
        assert!(!island.pressing);
        assert!(island.grab.is_none());
        assert_eq!(island.moved, 0.0);
        assert!(island.tap_until.is_none());
    }

    #[test]
    fn island_option_card_supports_single_multi_and_wizard_selection_and_secret_guard() {
        let app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let mut island = Island::new(app.handle(), (WIN_W, 420.0), PathBuf::new());

        // 1. Single-question single-select: renders clickable options & 1-click sends with feedback.
        let mut s = state();
        s.screen_island = true;
        s.messages.push(json!({
            "id": "m-q1",
            "role": "question",
            "action": {
                "id": "q-single",
                "bot_id": "alpha",
                "payload_hash": "hash-1",
                "status": "pending",
                "request": {
                    "body": {
                        "questions": [{
                            "question": "想看什么比赛？",
                            "options": ["足球", "篮球", "网球"],
                            "multiple": false
                        }]
                    }
                }
            }
        }));
        let shown = wanted(&s).expect("shown with pending question");
        assert_eq!(shown.actions.len(), 1);
        assert!(matches!(
            shown.status,
            Some(Status::Waiting { count: 1, .. })
        ));
        island.apply_shown(shown);
        assert!(!island.folded());
        assert!(island.active_card().is_some());

        let mut rt = rune::Runtime::new(island, view, (WIN_W, 420.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("screen-island-card").is_some());
        assert!(rt.find("screen-island-option-0-0").is_some());
        assert!(rt.find("screen-island-option-0-1").is_some());
        assert!(rt.find("screen-island-option-0-2").is_some());
        assert!(
            rt.find("screen-island-question-submit").is_none(),
            "single-select 1-question submits immediately on click"
        );
        let item = rt.state.shown.as_ref().unwrap().actions[0].clone();
        rt.update(|island, _| island.pick_option(&item, 0, "篮球".into()));
        assert!(
            rt.state
                .feedback
                .as_ref()
                .is_some_and(|(msg, _)| msg.contains("篮球")),
            "1-click choice must surface inline confirmation feedback"
        );

        // 2. Multi-question wizard: single-select auto-advances 1/2 -> 2/2 and formats both answers.
        s.messages.clear();
        s.messages.push(json!({
            "id": "m-q2",
            "role": "question",
            "action": {
                "id": "q-wizard",
                "bot_id": "alpha",
                "payload_hash": "hash-2",
                "status": "pending",
                "request": {
                    "body": {
                        "questions": [
                            {"question": "主题？", "options": ["浅色", "深色"], "multiple": false},
                            {"question": "功能？", "options": ["搜索", "导出"], "multiple": true}
                        ]
                    }
                }
            }
        }));
        let shown_w = wanted(&s).unwrap();
        let w_item = shown_w.actions[0].clone();
        rt.update(|island, _| {
            island.apply_shown(shown_w);
            assert_eq!(island.card_draft.step, 0);
            island.pick_option(&w_item, 0, "深色".into());
            assert_eq!(
                island.card_draft.step, 1,
                "single-select advances wizard step"
            );
            island.pick_option(&w_item, 1, "搜索".into());
            island.pick_option(&w_item, 1, "导出".into());
        });
        let cards::CardKind::Question { steps } = &w_item.kind else {
            panic!("expected question");
        };
        let formatted = cards::format_answers(steps, &rt.state.card_draft.chosen).unwrap();
        assert_eq!(formatted, "主题？：深色\n功能？：搜索、导出");

        // 3. Secret question: never exposes inline secret input, offers Fill in app + Skip.
        s.messages.clear();
        s.messages.push(json!({
            "id": "m-q3",
            "role": "question",
            "action": {
                "id": "q-secret",
                "bot_id": "alpha",
                "payload_hash": "hash-3",
                "status": "pending",
                "request": {
                    "body": {
                        "questions": [{"question": "输入 API Key", "secret": true}]
                    }
                }
            }
        }));
        let shown_sec = wanted(&s).unwrap();
        rt.update(|island, _| island.apply_shown(shown_sec));
        rt.frame(0.0);
        assert!(rt.find("screen-island-question-open").is_some());
        assert!(rt.find("screen-island-question-skip").is_some());
        assert!(rt.find("screen-island-option-0-0").is_none());

        // 4. Terminal handoff question: never runs inline, offers View + Skip.
        s.messages.clear();
        s.messages.push(json!({
            "id": "m-q4",
            "role": "question",
            "action": {
                "id": "q-term",
                "bot_id": "alpha",
                "payload_hash": "hash-4",
                "status": "pending",
                "request": {
                    "body": {
                        "questions": [{
                            "question": "需要在本机终端执行 sudo",
                            "options": [],
                            "command": "sudo brew install ripgrep",
                            "cwd": "/Users/demo/project"
                        }]
                    }
                }
            }
        }));
        let shown_term = wanted(&s).unwrap();
        rt.update(|island, _| island.apply_shown(shown_term));
        rt.frame(0.0);
        assert!(rt.find("screen-island-question-open").is_some());
        assert!(rt.find("screen-island-question-skip").is_some());
        assert!(rt.find("screen-island-option-0-0").is_none());
    }

    #[test]
    fn island_approval_card_tiers_low_risk_vs_high_risk_and_supports_paging_and_collapse() {
        let app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let mut island = Island::new(app.handle(), (WIN_W, 420.0), PathBuf::new());
        let mut s = state();
        s.screen_island = true;
        s.bots[0]["pending_actions"] = json!(1);
        s.bots[1]["pending_actions"] = json!(1);
        s.waiting = vec![
            json!({
                "id": "ap-safe",
                "bot_id": "alpha",
                "home": "alpha",
                "payload_hash": "h-safe",
                "status": "pending",
                "connector": "github",
                "request": {"method": "POST", "path": "/repos/genmuon/genmubot/issues/1/comments", "body": {"body": "LGTM"}}
            }),
            json!({
                "id": "ap-risky",
                "bot_id": "beta",
                "home": "beta",
                "payload_hash": "h-risky",
                "status": "pending",
                "connector": "ssh-deploy",
                "request": {"method": "POST", "path": "/deploy", "body": {"target": "prod"}}
            }),
        ];
        island.apply_shown(wanted(&s).unwrap());
        let mut rt = rune::Runtime::new(island, view, (WIN_W, 420.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        // Item 0: low-risk github comment -> shows Allow + Reject + Details + Pager.
        assert!(rt.find("screen-island-approval-allow").is_some());
        assert!(rt.find("screen-island-approval-reject").is_some());
        assert!(rt.find("screen-island-card-next").is_some());
        assert!(rt.find("screen-island-card-collapse").is_some());

        // Step to Item 1: high-risk ssh-deploy -> NEVER allows blind 1-click approve!
        rt.update(|island, _| island.step_card(1));
        rt.frame(0.0);
        assert!(
            rt.find("screen-island-approval-allow").is_none(),
            "high-risk ssh-deploy must not allow blind 1-click approve on the Dynamic Island"
        );
        assert!(rt.find("screen-island-approval-open").is_some());
        assert!(rt.find("screen-island-approval-reject").is_some());

        // Collapsing hides the card while keeping the pill; a brand-new action re-expands it.
        rt.update(|island, _| island.toggle_drawer());
        rt.frame(0.0);
        assert!(rt.find("screen-island-card").is_none());
        assert!(rt.state.drawer_collapsed);
        // Same actions do not re-open a collapsed drawer.
        let same_shown = wanted(&s).unwrap();
        rt.update(|island, _| island.apply_shown(same_shown));
        assert!(rt.state.drawer_collapsed);
        // Brand-new action auto-expands the drawer.
        s.waiting.push(json!({
            "id": "ap-new",
            "bot_id": "alpha",
            "home": "alpha",
            "payload_hash": "h-new",
            "status": "pending",
            "connector": "permission",
            "request": {"method": "TOOL", "path": "/Read", "body": {"input": {"path": "README.md"}}}
        }));
        let fresh_shown = wanted(&s).unwrap();
        rt.update(|island, _| island.apply_shown(fresh_shown));
        assert!(
            !rt.state.drawer_collapsed,
            "new incoming pending action must auto-expand the island drawer"
        );
    }

    #[test]
    fn hover_pauses_news_expiry_and_magnetic_snap_and_bottom_clamp_work() {
        let app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let dir = tempfile::tempdir().unwrap();
        let place_file = dir.path().join("screen-island-place");
        let mut island = Island::new(
            app.handle(),
            (WIN_W, ISLAND + NEWS + 2.0 * PAD),
            place_file.clone(),
        );
        let mut s = state();
        s.screen_island = true;
        s.bots[1]["working"] = json!(true);
        let shown = wanted(&s).unwrap();
        // Background working bot names itself in the working line.
        assert!(matches!(
            &shown.status,
            Some(Status::Working { bot, line, .. }) if bot == "beta" && line.starts_with("翻译 · ")
        ));
        // Selected bot working takes priority over background bot.
        s.bots[0]["working"] = json!(true);
        let shown_sel = wanted(&s).unwrap();
        assert!(matches!(
            &shown_sel.status,
            Some(Status::Working { bot, line, .. }) if bot == "alpha" && !line.starts_with("翻译 · ")
        ));

        // News pauses while hovered and shows dismiss button.
        island.apply_shown(shown);
        island.news = Some(NewsBanner {
            notice: Notice {
                id: String::new(),
                title: "翻译".into(),
                body: "执行失败".into(),
                target: Target {
                    bot: "beta".into(),
                    tab: None,
                },
            },
            danger: true,
            expires: Instant::now() + Duration::from_millis(50),
            paused: None,
        });
        island.hover[0] = true;
        let mut tx = rune::Tx::default();
        assert!(!tick(&mut island, 0.0, &mut tx));
        assert!(island.news.as_ref().unwrap().paused.is_some());
        // Leaving hover gives at least HOVER_GRACE before disappearing.
        island.hover[0] = false;
        assert!(!tick(&mut island, 0.0, &mut tx));
        assert!(island.news.is_some());
        island.dismiss_news();
        assert!(island.news.is_none());

        // Dragging near top-center magnetically snaps back to None and deletes place_file.
        let screen = Some((1440.0, 900.0));
        let center_x = (1440.0 - WIN_W) / 2.0;
        std::fs::write(&place_file, "100,200").unwrap();
        island.at = Some([100.0, 200.0]);
        drag_with(
            &mut island,
            rune::Phase::Down,
            false,
            Some([120.0, 220.0]),
            screen,
            &mut tx,
        );
        drag_with(
            &mut island,
            rune::Phase::Move,
            false,
            Some([center_x + 25.0, MARGIN + 25.0]),
            screen,
            &mut tx,
        );
        drag_with(
            &mut island,
            rune::Phase::Up,
            false,
            Some([center_x + 25.0, MARGIN + 25.0]),
            screen,
            &mut tx,
        );
        assert_eq!(
            island.at, None,
            "drag near top-center must magnetically snap home"
        );
        assert!(
            !place_file.exists(),
            "snapping home must clear custom place_file"
        );

        // Expanding a tall card near the bottom of the screen clamps window_y on-screen.
        assert_eq!(window_y(820.0, 320.0, screen), 580.0);
        assert_eq!(window_y(120.0, 320.0, screen), 120.0);
    }

    #[test]
    fn island_question_prompt_links_can_be_copied_from_card() {
        const URL: &str = "https://cdn.example.com/assets/news-ja-sample-known-issues-20260101.js";
        let app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let mut island = Island::new(app.handle(), (WIN_W, 420.0), PathBuf::new());

        let mut s = state();
        s.screen_island = true;
        s.messages.push(json!({
            "id": "m-q-url",
            "role": "question",
            "action": {
                "id": "q-url",
                "bot_id": "alpha",
                "payload_hash": "hash-url",
                "status": "pending",
                "request": {
                    "body": {
                        "questions": [{
                            "question": format!("打开 {URL} （刚上传的新文件）是什么结果？"),
                            "options": ["能看到 JS 代码文本", "403", "404/其他"],
                            "multiple": false
                        }]
                    }
                }
            }
        }));
        let shown = wanted(&s).expect("shown with URL question");
        island.apply_shown(shown);

        let clipboard = rune::clipboard::memory();
        let mut rt = rune::Runtime::new(island, view, (WIN_W, 420.0), rune::Env::new(false, 1.0));
        rt.use_clipboard(&clipboard);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);

        let (x, y) = rt
            .find("screen-island-copy-link-0")
            .expect("island card must expose Copy Link button for URL prompts");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(clipboard.text().as_deref().map(String::as_str), Some(URL));
        assert!(rt.state.feedback.is_some());
    }

    mod localization_tests {
        use super::*;

        struct LanguageGuard;
        impl Drop for LanguageGuard {
            fn drop(&mut self) {
                genmubot_client_core::i18n::set_language("zh");
            }
        }

        #[test]
        #[ignore = "switches the whole process's language; run alone: cargo test --lib localization_tests -- --ignored --test-threads=1"]
        fn the_switcher_list_and_its_delete_question_fit_in_every_language() {
            let _guard = LanguageGuard;
            let size = (WIN_W, 300.0);
            let mut misfits = Vec::new();
            for &(lang, _) in &genmubot_client_core::i18n::LANGUAGES {
                genmubot_client_core::i18n::set_language(lang);
                let app = App::new(crate::app_spec::workbench(|_, _, _| false));
                let mut island = Island::new(app.handle(), size, PathBuf::new());
                let mut s = state();
                s.screen_island = true;
                island.apply_shown(wanted(&s).unwrap());
                let mut rt = rune::Runtime::new(island, view, size, rune::Env::new(false, 1.0));
                for asking in [None, Some("t1")] {
                    rt.update(move |island, _| {
                        island.set_open(true);
                        island.asking = asking.map(str::to_owned);
                    });
                    rt.frame(0.0);
                    rt.settle_all();
                    rt.frame(0.0);
                    let elements = rt.elements();
                    assert_eq!(
                        elements
                            .iter()
                            .any(|e| e.key.as_deref() == Some("screen-island-ask-delete")),
                        asking.is_some(),
                        "[{lang}] ask row with asking={asking:?}"
                    );
                    let list = elements
                        .iter()
                        .find(|e| e.key.as_deref() == Some("screen-island-list"))
                        .expect("list open");
                    let right = list.rect[0] + list.rect[2];
                    for e in elements.iter().filter(|e| e.rect[1] >= list.rect[1]) {
                        let Some(words) = e.text.as_deref() else {
                            continue;
                        };
                        if e.text_cut || e.rect[0] + e.rect[2] > right + 0.5 {
                            misfits.push(format!("[{lang}] {words:?} asking={asking:?}"));
                        }
                    }
                }
            }
            assert!(misfits.is_empty(), "{}", misfits.join("\n"));
        }
    }
}
