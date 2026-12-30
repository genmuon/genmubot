//! Navigation, controls, chat motion and the aurora's independent 15 Hz updates.
use crate::model::State;
use rune::{Curve, Easing, El, Live, Spring, SpringPair, Transition, Tx};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    time::Duration,
};

const MAX_ANCHORS: usize = 256;

const HZ: f64 = 15.0;
const STEPS: [u64; 2] = [540, 810]; // 36s and 54s at 15 Hz.
const RESTING_GLOW: f32 = 0.8;
/// flow.css --ui-flow-time: 9s a loop, on the aurora's 15 Hz steps.
const BAND_STEPS: u64 = 135;
/// One band tile; the web's tile is the key's own width, so this is a typical key.
pub(crate) const BAND_TILE: f32 = 160.0;

/// How far the primary keys' light band has drifted: -BAND_TILE to 0, shared by every key on
/// the UI thread.
pub(crate) fn band() -> Live<[f32; 2]> {
    thread_local!(static BAND: Live<[f32; 2]> = Live::new([0.0, 0.0]));
    BAND.with(Live::clone)
}
pub(crate) const PRESS: Curve = Curve::tween(0.08, Easing::EASE_OUT);
pub(crate) const CONTROL_SPRING: Curve = Curve::tween(0.26, Easing::cubic(0.2, 1.12, 0.32, 1.0));

/// Only the non-interactive face travels. Its label, focus ring and hit target
/// belong to the live button even when a second press reverses the flight.
pub(super) fn selection(face: El, strip: &str, radius: f32) -> El {
    let key = format!("selection-{strip}");
    face.key(key.clone())
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .radius(radius)
        .inert()
        .a11y_hidden()
        .paint_order(-1)
        .animated_changes()
        .transition(Transition::none())
        .matched(key)
        .matched_in_place()
        .matched_motion(Curve::tween(0.24, Easing::cubic(0.2, 0.76, 0.22, 1.0)))
}

#[derive(Default)]
struct PageSlide {
    previous: RefCell<Option<String>>,
    switched: Cell<bool>,
}

impl PageSlide {
    fn observe(&self, page: Option<&str>) {
        let mut previous = self.previous.borrow_mut();
        if previous.as_deref() != page {
            // The first page of a newly opened surface needs no entrance.
            self.switched.set(previous.is_some() && page.is_some());
            *previous = page.map(str::to_owned);
        }
    }
}

pub(super) fn mark_enter() -> Transition {
    Transition::scale(0.7).springs(SpringPair::new(super::parts::fast(), Spring::NONE))
}

/// The incoming pane moves alone. Its surface is opaque from the first frame,
/// even over live glass, and an interrupted pane never lingers on top.
pub(super) fn page_enter(dx: f32, dy: f32) -> Transition {
    Transition::offset(dx, dy).springs(SpringPair::new(
        Spring::from_motion(0.25, 0.0),
        Spring::NONE,
    ))
}

// Native windows have no preceding commit to transition from. A one-shot
// sequence also survives instant layout updates in the chat sidebar.
const fn slide(x: f32, y: f32) -> [rune::Beat; 2] {
    [
        rune::Beat::new(0.).translate(x, y),
        rune::Beat::new(0.24).easing(Easing::cubic(0.2, 0.76, 0.22, 1.)),
    ]
}

pub(super) fn page_arrival() -> rune::Sequence {
    const UP: &[rune::Beat] = &slide(0., 14.);
    rune::Sequence::new(UP)
}

pub(super) fn side_arrival(back: bool) -> rune::Sequence {
    const FORWARD: &[rune::Beat] = &slide(12., 0.);
    const BACK: &[rune::Beat] = &slide(-12., 0.);
    rune::Sequence::new(if back { BACK } else { FORWARD })
}

#[derive(Default)]
struct PinArrivals {
    known: Option<HashSet<String>>,
    incoming: HashSet<String>,
    commit: u64,
}

#[derive(Default)]
struct AnchorCache {
    rects: HashMap<String, [f32; 4]>,
    mounted: HashMap<String, u64>,
    order: VecDeque<String>,
    current_commit: u64,
}

// Only the first direct handoff from the bouncing Bots to the workbench
// gets a wave. Reconnecting or returning from setup is ordinary navigation.
#[derive(Default, Clone, Copy)]
enum Launch {
    #[default]
    Waiting,
    Mounting,
    Ripple(f64),
    Done,
}

const WAVE_SECONDS: f64 = 1.16;

pub struct MotionState {
    /// Keep a completed counter mounted until the last icon has landed.
    pub(crate) landing: HashMap<String, (usize, f64)>,
    pub glow: [Live<f32>; 2],
    settings: PageSlide,
    pub(super) workbench_mount: Cell<Option<u64>>,
    launch: Cell<Launch>,
    chat_mount: Cell<Option<(u64, u64)>>,
    pins: RefCell<PinArrivals>,
    enabled: Cell<bool>,
    reduced: Cell<bool>,
    epoch: Option<f64>,
    scheduled: Option<u64>,
    paused_at: Option<f64>,
    glass: RefCell<HashMap<u32, f64>>,
    glass_time: f64,
    glass_paused: Option<f64>,
    anchors: RefCell<AnchorCache>,
    last_business_commit: u64,
    next_business_poll: Option<f64>,
    #[cfg(test)]
    pub(crate) business_polls: usize,
}
impl Default for MotionState {
    fn default() -> Self {
        Self {
            landing: HashMap::new(),
            glow: STEPS.map(|_| Live::new(RESTING_GLOW)),
            settings: PageSlide::default(),
            workbench_mount: Cell::default(),
            launch: Cell::default(),
            chat_mount: Cell::default(),
            pins: RefCell::new(PinArrivals::default()),
            enabled: Cell::new(false),
            reduced: Cell::new(false),
            epoch: None,
            scheduled: None,
            paused_at: None,
            glass: RefCell::new(HashMap::new()),
            glass_time: 0.0,
            glass_paused: None,
            anchors: RefCell::new(AnchorCache::default()),
            last_business_commit: 0,
            next_business_poll: None,
            #[cfg(test)]
            business_polls: 0,
        }
    }
}
impl MotionState {
    pub(crate) fn anchor(&self, key: &str) -> Option<[f32; 4]> {
        self.anchors.borrow().rects.get(key).copied()
    }
    /// Marks `key` as mounted in the current view commit so bounded eviction never drops live
    /// chrome triggers (e.g. `settings-entry`, `new-bot`, `composer`) while unmounted scroll rows
    /// churn past `MAX_ANCHORS`.
    pub fn mark_mounted_anchor(&self, key: &str) {
        let commit = rune::commit_generation();
        let mut anchors = self.anchors.borrow_mut();
        if commit > anchors.current_commit {
            anchors.current_commit = commit;
        }
        anchors.mounted.insert(key.to_owned(), commit);
    }
    /// Marks `key` mounted for the current view commit and records its drawn rect when layout runs.
    pub fn track_anchor(&self, el: El, key: impl Into<String>) -> El {
        let key = key.into();
        self.mark_mounted_anchor(&key);
        el.on_drawn_layout_tx(move |s: &mut State, rect, tx| {
            s.motion.record_anchor(&key, rect);
            tx.live_only();
        })
    }
    pub fn record_anchor(&self, key: &str, rect: [f32; 4]) {
        if rect.iter().all(|v| v.is_finite()) && rect[2] > 0.0 && rect[3] > 0.0 {
            let mut anchors = self.anchors.borrow_mut();
            if anchors.rects.contains_key(key)
                && let Some(pos) = anchors.order.iter().position(|k| k == key)
            {
                anchors.order.remove(pos);
            }
            anchors.order.push_back(key.to_owned());
            anchors.rects.insert(key.to_owned(), rect);
            let commit = anchors.current_commit;
            while anchors.rects.len() > MAX_ANCHORS {
                let Some(pos) = anchors.order.iter().position(|candidate| {
                    if commit == 0 {
                        !anchors.mounted.contains_key(candidate)
                    } else {
                        anchors
                            .mounted
                            .get(candidate)
                            .is_none_or(|&seen| seen.saturating_add(1) < commit)
                    }
                }) else {
                    break;
                };
                let Some(evicted) = anchors.order.remove(pos) else {
                    break;
                };
                anchors.rects.remove(&evicted);
                anchors.mounted.remove(&evicted);
            }
            if anchors.mounted.len() > MAX_ANCHORS * 2 && commit > 0 {
                anchors
                    .mounted
                    .retain(|_, &mut seen| seen.saturating_add(1) >= commit);
            }
        }
    }
    pub fn observe(&self, width: f32, enabled: bool, reduced: bool) {
        self.enabled
            .set(enabled && width.is_finite() && width > 0.0);
        self.reduced.set(reduced);
    }
    pub(super) fn handoff(&self, cx: &rune::Cx<State>) -> Option<El> {
        if matches!(self.launch.get(), Launch::Waiting) {
            self.launch.set(
                if !cx.is_reduced_motion() && cx.layout_size("startup-surface").is_some() {
                    Launch::Mounting
                } else {
                    Launch::Done
                },
            );
        }
        matches!(self.launch.get(), Launch::Mounting | Launch::Ripple(_)).then(|| {
            rune::el()
                .key("startup-ripple")
                .absolute(0., 0.)
                .w_full()
                .h_full()
                .effect(crate::liquid::RIPPLE)
                .effect_backdrop(true)
                .inert()
                .a11y_hidden()
                .transition(Transition::none())
                .on_mount(|_: &mut State, tx| tx.wake_after(Duration::ZERO))
        })
    }

    pub(crate) fn wave(&self, now: f64) -> Option<f32> {
        if self.reduced_motion() {
            return None;
        }
        match self.launch.get() {
            Launch::Mounting => Some(0.),
            Launch::Ripple(start) => {
                let t = (now - start) / WAVE_SECONDS;
                (t < 1.0).then_some(t.max(0.0) as f32)
            }
            _ => None,
        }
    }

    pub fn reduced_motion(&self) -> bool {
        self.reduced.get()
    }
    pub(crate) fn hover_glass(&self, id: u32, hovered: bool, tx: &mut Tx) {
        if hovered {
            self.glass.borrow_mut().entry(id).or_insert(self.glass_time);
            tx.wake_after(Duration::ZERO);
        } else {
            self.glass.borrow_mut().remove(&id);
        }
    }
    pub(crate) fn retain_glass(&self, mounted: impl Fn(u32) -> bool) {
        self.glass.borrow_mut().retain(|id, _| mounted(*id));
    }
    /// Glass.css's six-second, 90-step edge. Reduced motion shows the resting edge.
    pub(crate) fn glass_edge(&self, id: u32) -> [f32; 2] {
        let Some(start) = self.glass.borrow().get(&id).copied() else {
            return [0.0; 2];
        };
        if self.reduced.get() {
            return [0.0, 1.0];
        }
        let elapsed = (self.glass_time - start).max(0.0);
        [
            ((elapsed * HZ).floor() % 90.0 / 90.0) as f32,
            (elapsed / 0.26).min(1.0) as f32,
        ]
    }
    // Glass edges share Flow's paint clock, even without a chosen glow colour.
    fn step_glass(&mut self, now: f64, visible: bool) {
        if !now.is_finite() {
            return;
        }
        self.glass_time = now;
        if !visible {
            self.glass_paused.get_or_insert(now);
            return;
        }
        if let Some(paused) = self.glass_paused.take() {
            for started in self.glass.borrow_mut().values_mut() {
                *started += (now - paused).max(0.0);
            }
        }
    }
    pub fn trigger_key(&self) -> String {
        format!("aurora-clock-{}-{}", self.enabled.get(), self.reduced.get())
    }

    /// Whether the 15 Hz Flow aurora is currently scheduling visual wakeups.
    pub(crate) fn aurora_active(&self) -> bool {
        self.scheduled.is_some()
    }

    /// Whether `app::poll` should run the full business pollers on this tick rather than taking
    /// the visual-only aurora fast path.
    pub(crate) fn should_run_business_poll(&self, now: f64, commit_gen: u64) -> bool {
        if !self.aurora_active() || commit_gen == 0 || commit_gen != self.last_business_commit {
            return true;
        }
        self.next_business_poll
            .is_none_or(|due| !now.is_finite() || now >= due)
    }

    /// Records that the business pollers ran at `(now, commit_gen)` and sets the next idle
    /// heartbeat deadline (500 ms, matching `desktop::poll`).
    pub(crate) fn note_business_poll(&mut self, now: f64, commit_gen: u64) {
        self.last_business_commit = commit_gen;
        self.next_business_poll = now.is_finite().then_some(now + 0.5);
        #[cfg(test)]
        {
            self.business_polls += 1;
        }
    }
    /// Publishes corner brightness and the button band together. Only request new wakes.
    fn step(&mut self, now: f64, visible: bool) -> Option<Duration> {
        if !self.enabled.get() || self.reduced.get() {
            self.epoch = None;
            self.scheduled = None;
            self.paused_at = None;
            for light in &self.glow {
                light.set(RESTING_GLOW);
            }
            band().set([0.0, 0.0]);
            return None;
        }
        if !visible || !now.is_finite() {
            if now.is_finite() {
                self.paused_at.get_or_insert(now);
            }
            self.scheduled = None;
            return None;
        }
        if let Some(paused) = self.paused_at.take()
            && let Some(epoch) = self.epoch.as_mut()
        {
            *epoch += (now - paused).max(0.0);
        }
        let epoch = *self.epoch.get_or_insert(now);
        let elapsed = (now - epoch).max(0.0);
        let tick = (elapsed * HZ + 1e-8).floor() as u64;
        let next = tick.saturating_add(1);
        if self.scheduled == Some(next) {
            return None;
        }
        // Stay still on screen. Start at the resting strength so toggling motion
        // does not flash either corner on the first frame.
        for (light, steps) in self.glow.iter().zip(STEPS) {
            let phase = (tick % steps) as f32 / steps as f32 * std::f32::consts::TAU;
            light.set(RESTING_GLOW + 0.2 * phase.sin());
        }
        let progress = (tick % BAND_STEPS) as f32 / BAND_STEPS as f32;
        band().set([(progress - 1.0) * BAND_TILE, 0.0]);
        self.scheduled = Some(next);
        Some(Duration::from_secs_f64(
            ((next as f64 / HZ) - elapsed).max(0.000_001),
        ))
    }
}

pub(super) fn observe(s: &State, width: f32, reduced: bool) {
    s.motion.observe(
        width,
        crate::theme::uses_flow(s) && (!s.fixture || s.boot["_rune_fixture_animation"] == true),
        reduced,
    );
    if !s
        .panel
        .as_deref()
        .is_some_and(|panel| panel == "bot-settings" || super::panels::is_settings_page(panel))
    {
        s.motion.settings.observe(None);
    }
}

pub(super) fn settings_page(s: &State, page: &str, content: El, dx: f32) -> El {
    let track = &s.motion.settings;
    track.observe(Some(page));
    let enter = if track.switched.get() && !s.motion.reduced_motion() {
        page_enter(dx, if dx == 0.0 { 14.0 } else { 0.0 })
    } else {
        Transition::none()
    };
    content
        .key(format!("settings-page-{page}"))
        .transition(enter)
}

/// Land the whole viewport on a conversation switch, including its scrollbar wrapper.
/// Layout may build it more than once in that commit. Later steps keep their entrances.
pub(super) fn chat_viewport(s: &State, viewport: El) -> El {
    let commit = rune::commit_generation();
    if let Some((view, mounted)) = s.motion.chat_mount.get()
        && view == s.chat_view
        && mounted != commit
    {
        return viewport;
    }
    // The placeholder can precede the first page by several commits.
    if !s.messages.is_empty() {
        s.motion.chat_mount.set(Some((s.chat_view, commit)));
    }
    viewport.instant_entrances()
}

pub(super) fn clear_pins(s: &State) {
    s.motion.pins.replace(PinArrivals::default());
}

pub(super) fn observe_pins<'a>(s: &State, ids: impl Iterator<Item = &'a str> + Clone) {
    let mut pins = s.motion.pins.borrow_mut();
    let commit = rune::commit_generation();
    if pins.commit != commit {
        pins.incoming.clear();
        pins.commit = commit;
    }
    if !s.bots_loaded {
        return;
    }
    if let Some(known) = &pins.known {
        let mut count = 0;
        if ids.clone().all(|id| {
            count += 1;
            known.contains(id)
        }) && count == known.len()
        {
            return;
        }
    }
    let current: HashSet<String> = ids.map(str::to_owned).collect();
    if let Some(known) = pins.known.take() {
        pins.incoming.retain(|id| current.contains(id));
        pins.incoming.extend(current.difference(&known).cloned());
    }
    pins.known = Some(current);
}

pub(super) fn pinned_avatar(s: &State, id: &str, content: El) -> El {
    let transition = if !s.motion.reduced.get() && s.motion.pins.borrow().incoming.contains(id) {
        // The tile drops only its avatar 40% of its own height. Rune's presentation
        // transform keeps the tile and all surrounding layout at their final positions.
        Transition::offset(0.0, -22.4)
            .combined(Transition::scale_anchor(1.10, rune::Vec2::new(0.5, 0.0)))
            .springs(SpringPair::new(Spring::from_motion(0.8, 0.0), Spring::NONE))
    } else {
        Transition::none()
    };
    content
        .key(format!("pinned-avatar-{id}"))
        .transition(transition)
}

/// Let text behind the dialog soften first and return to focus last.
pub(crate) fn backdrop_fade(s: &State) -> Transition {
    if s.motion.reduced_motion() {
        Transition::none()
    } else {
        Transition::opacity().springs(SpringPair::new(
            Spring::from_motion(0.14, 0.0),
            Spring::from_motion(0.22, 0.0),
        ))
    }
}

pub(super) fn dialog_fade(s: &State) -> Transition {
    overlay_transition(Transition::opacity(), false, s.motion.reduced_motion())
}

/// The outgoing dialog fades in place. Only its presentation lingers, never its hit targets.
pub(super) fn overlay_transition(effect: Transition, menu: bool, reduced: bool) -> Transition {
    if reduced {
        Transition::none()
    } else if menu {
        // Menu.css: a menu opens over --ui-motion-menu (180ms) and closes over
        // --ui-motion-exit (120ms).
        effect.springs(SpringPair::with_exit_ratio(
            Spring::from_motion(0.18, 0.0),
            0.12 / 0.18,
        ))
    } else {
        let timing = SpringPair::new(
            Spring::from_motion(0.26, 0.0),
            Spring::from_motion(0.15, 0.0),
        );
        Transition::asymmetric(effect, Transition::opacity()).springs(timing)
    }
}

/// The surface scales about the actual opener's drawn box, with a centered fallback.
/// Only the presentation changes; focus, requests and hit targets remain live.
pub(super) fn anchored_overlay(
    s: &State,
    panel: &str,
    bounds: [f32; 4],
    reduced: bool,
    origin: [f32; 2],
) -> Transition {
    let target = super::sidebar::bar_key(s, panel)
        .map(str::to_owned)
        .or_else(|| match panel {
            "bot-menu" => s.bot_menu.bot.as_ref().map(|id| format!("bot-{id}")),
            "new-bot" => Some("new-bot".to_owned()),
            "settings"
            | "appearance"
            | "providers"
            | "mail"
            | "account"
            | "about"
            | "usage"
            | super::panels::screen::PAGE => Some("settings-entry".into()),
            _ => None,
        });
    let anchor = target.and_then(|key| s.motion.anchor(&key));
    let pivot = anchor.map_or([0.5, 0.5], |rect| {
        anchor_pivot(rect, bounds, crate::theme::zoom(s), origin)
    });
    let effect = Transition::scale_anchor(0.97, rune::Vec2::new(pivot[0], pivot[1]))
        .combined(Transition::offset(0.0, 8.0));
    overlay_transition(effect, false, reduced)
}

/// Keep the animation origin on the menu even when the opener belongs to another window.
pub(super) fn menu_transition([x, y]: [f32; 2], reduced: bool) -> Transition {
    let toward = if y <= 0.5 { -4.0 } else { 4.0 };
    let effect = Transition::scale_anchor(0.98, rune::Vec2::new(x.clamp(0., 1.), y.clamp(0., 1.)))
        .combined(Transition::offset(0.0, toward));
    overlay_transition(effect, true, reduced)
}

fn anchor_pivot(source: [f32; 4], bounds: [f32; 4], zoom: f32, origin: [f32; 2]) -> [f32; 2] {
    [
        ((source[0] + source[2] * 0.5 - origin[0]) / zoom - bounds[0]) / bounds[2],
        ((source[1] + source[3] * 0.5 - origin[1]) / zoom - bounds[1]) / bounds[3],
    ]
}

pub fn poll(s: &mut State, time: f64, tx: &mut Tx) -> bool {
    let visible =
        (s.fixture && s.boot["_rune_fixture_animation"] == true) || crate::desktop::visible();
    s.motion.step_glass(time, visible);
    if let Some(wait) = s.motion.step(time, visible) {
        tx.wake_after(wait);
    }
    // The first workspace frame may compile the glass pipeline. Keep it fully
    // covered and start the clock on the following tick, after that work.
    if matches!(s.motion.launch.get(), Launch::Mounting) {
        s.motion.launch.set(Launch::Ripple(tx.clock()));
        tx.wake_after(Duration::from_secs_f64(WAVE_SECONDS));
    }
    let finished =
        matches!(s.motion.launch.get(), Launch::Ripple(_)) && s.motion.wave(tx.clock()).is_none();
    if finished {
        s.motion.launch.set(Launch::Done);
    }
    let count = s.motion.landing.len();
    let reduced = s.motion.reduced_motion();
    s.motion
        .landing
        .retain(|_, (_, until)| !reduced && *until > tx.clock());
    if count != s.motion.landing.len() {
        if !reduced {
            tx.animated();
        }
        return true;
    }
    finished
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Ime, Runtime};
    use serde_json::json;

    #[test]
    fn opener_anchor_accounts_for_zoom_and_the_canvas_origin() {
        let pivot = anchor_pivot(
            [92.0, 173.5, 20.0, 20.0],
            [20.0, 40.0, 200.0, 100.0],
            1.3,
            [11.0, 34.0],
        );
        assert!((pivot[0] - 0.25).abs() < 0.00001);
        assert!((pivot[1] - 0.75).abs() < 0.00001);
        let plain = anchor_pivot(
            [60.0, 105.0, 20.0, 20.0],
            [20.0, 40.0, 200.0, 100.0],
            1.0,
            [0.0, 0.0],
        );
        assert_eq!(plain, [0.25, 0.75]);
    }

    #[test]
    fn glass_edge_has_css_steps_and_reduced_hidden_or_unmounted_surfaces_do_not_loop() {
        let mut s = MotionState::default();
        let mut tx = Tx::default();
        s.observe(1000.0, true, false);
        s.hover_glass(4, true, &mut tx);
        s.step_glass(0.26, true);
        assert_eq!(s.glass_edge(4)[1], 1.0);
        s.step_glass(3.0, true);
        assert_eq!(s.glass_edge(4), [0.5, 1.0]);
        s.step_glass(3.0, false);
        s.step_glass(30.0, false);
        s.step_glass(33.0, true);
        assert_eq!(s.glass_edge(4), [0.5, 1.0]);
        s.observe(1000.0, true, true);
        s.step_glass(34.0, true);
        assert_eq!(s.glass_edge(4), [0.0, 1.0]);
        s.retain_glass(|_| false);
        assert_eq!(s.glass_edge(4), [0.0, 0.0]);
        s.step_glass(35.0, true);
    }

    #[test]
    fn aurora_resumes_at_its_paused_brightness() {
        let mut s = MotionState::default();
        s.observe(1000.0, true, false);
        s.step(0.0, true);
        s.step(3.0, true);
        let before = s.glow[0].get();
        s.step(3.0, false);
        s.step(30.0, false);
        s.step(33.0, true);
        assert_eq!(s.glow[0].get(), before);
    }

    fn chat_runtime(reduced: bool) -> Runtime<State> {
        let s = State {
            fixture: true,
            ready: true,
            selected: Some("alpha".into()),
            bots: vec![
                json!({"id":"alpha","name":"First","provider":"codex"}),
                json!({"id":"beta","name":"Second","provider":"codex"}),
            ],
            ..State::default()
        };
        let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
        rt.set_system_reduced_motion(reduced);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    #[test]
    fn switching_bots_shows_the_chat_immediately_and_keeps_the_composer_in_place() {
        for reduced in [false, true] {
            let mut rt = chat_runtime(reduced);
            let before = rt.presented("chat-page-alpha").unwrap();
            let scroll = rt.presented("chat-scroll").unwrap();
            let composer = rt.presented("composer-zone").unwrap();

            let (x, y) = rt.find("bot-beta").unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
            assert_eq!(rt.state.selected.as_deref(), Some("beta"));
            assert_eq!(rt.presented("chat-page-beta").unwrap(), before);
            assert_eq!(rt.presented("composer-zone").unwrap(), composer);
            assert!(rt.find("chat-page-alpha").is_none());
            rt.frame(0.04);
            let (during, ink) = rt.presented("chat-scroll").unwrap();
            assert_eq!(ink, 1.);
            assert_eq!(during[1] > scroll.0[1], !reduced, "{during:?} {scroll:?}");
            assert_eq!(rt.presented("composer-zone").unwrap(), composer);

            let (x, y) = rt.find("composer-input/scroll/input").unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
            rt.ime(Ime::Commit("中".into()));
            rt.frame(0.0);
            assert_eq!(rt.state.composer.text, "中");
            rt.settle_all();
            rt.frame(0.);
            assert_eq!(rt.presented("chat-scroll").unwrap(), scroll);
            rt.update(|s, _| {
                s.replace_messages(vec![json!({"role":"assistant","content":"Ready"})]);
            });
            rt.frame(0.);
            assert_eq!(rt.presented("chat-scroll").unwrap(), scroll);
        }
    }

    #[test]
    fn composer_tools_rotate_the_icon_without_moving_its_button() {
        let mut rt = chat_runtime(false);
        // The menu is there once it has a second thing to offer.
        rt.update(|s, _| {
            s.developer = true;
            s.boot = serde_json::json!({"connectors":[{"id":"github","status":"connected"}]});
        });
        rt.frame(0.0);
        let (before, _) = rt.presented("composer-plus").unwrap();
        let (icon, _) = rt.presented("composer-plus-icon").unwrap();
        let (x, y) = rt.find("composer-plus").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.frame(0.1);
        assert_eq!(rt.state.panel.as_deref(), Some("composer-tools"));
        assert_eq!(rt.presented("composer-plus").unwrap().0, before);
        assert!(rt.presented("composer-plus-icon").unwrap().0[2] > icon[2]);
    }

    #[test]
    fn a_dialog_dismisses_and_releases_input_while_it_is_entering() {
        for reduced in [false, true] {
            let mut rt = chat_runtime(reduced);
            let (x, y) = rt.find("settings-entry").unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.settle_all();
            rt.frame(0.0);
            let (x, y) = rt.find("owner-menu-settings").unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
            rt.frame(0.04);
            let (sheet, opacity) = rt.presented("settings-modal").unwrap();
            assert_eq!(rt.state.panel.as_deref(), Some("settings"));
            if reduced {
                assert_eq!(sheet[2], 760.0);
                assert_eq!(opacity, 1.0);
            } else {
                assert!(sheet[2] < 760.0);
                assert!(opacity < 1.0);
            }

            rt.key(rune::KeyEvent {
                key: rune::Key::Escape,
                mods: Default::default(),
            });
            rt.frame(0.0);
            assert!(rt.state.panel.is_none());
            assert!(rt.find("settings-modal").is_none());

            let (x, y) = rt.find("composer-input/scroll/input").unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
            rt.ime(Ime::Commit("中".into()));
            rt.frame(0.0);
            assert_eq!(rt.state.composer.text, "中");
        }
    }

    #[test]
    fn dialog_backdrop_leads_the_sheet_and_releases_after_it() {
        for reduced in [false, true] {
            let mut rt = chat_runtime(reduced);
            for key in ["settings-entry", "owner-menu-settings"] {
                let (x, y) = rt.find(key).unwrap();
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                rt.frame(0.);
                if key == "settings-entry" {
                    rt.settle_all();
                    rt.frame(0.);
                }
            }
            rt.frame(0.04);
            let shade = rt.presented("modal-shade").unwrap().1;
            let sheet = rt.presented("settings-modal").unwrap().1;
            if reduced {
                assert_eq!((shade, sheet), (1., 1.));
            } else {
                assert!(shade > sheet && sheet > 0.);
            }
            rt.settle_all();
            rt.frame(0.);
            rt.key(rune::KeyEvent {
                key: rune::Key::Escape,
                mods: Default::default(),
            });
            rt.frame(0.);
            rt.frame(0.04);
            let exiting = |key: &str| {
                rt.elements()
                    .into_iter()
                    .find(|e| e.exiting && e.key.as_deref() == Some(key))
                    .map(|e| e.opacity)
            };
            if reduced {
                assert_eq!(exiting("modal-shade"), None);
                assert_eq!(exiting("settings-modal"), None);
            } else {
                assert!(exiting("modal-shade").unwrap() > exiting("settings-modal").unwrap());
            }
            rt.settle_all();
            rt.frame(0.);
            assert!(rt.presented("modal-shade").is_none());
        }
    }

    #[test]
    fn form_thumbs_move_on_press_but_track_dragging_without_delay() {
        fn form(s: &State, _: &mut rune::Cx<State>) -> El {
            let kit = crate::theme::kit(false);
            let toggle = crate::theme::Toggle::new(s.developer)
                .hide_label()
                .on_toggle(|s| s.developer = !s.developer)
                .build(&kit)
                .key("toggle");
            let rail = crate::view::parts::Slider {
                key: "rail".into(),
                label: "Opacity".into(),
                value: s.composer_height.unwrap_or(0.0),
                min: 0.0,
                max: 100.0,
                step: 1.0,
                width: 116.0,
                value_text: String::new(),
                ticks: None,
                disabled: false,
            }
            .build(&kit, |s, v| s.composer_height = Some(v), |_, _| {});
            rune::col()
                .w_full()
                .h_full()
                .instant_changes()
                .child(toggle)
                .child(rail)
        }
        for reduced in [false, true] {
            let mut rt = Runtime::new(State::default(), form, (300.0, 96.0), Env::new(false, 1.0));
            rt.set_system_reduced_motion(reduced);
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            for (key, thumb, travel) in [
                ("toggle", "toggle/control/thumb", 14.0),
                ("rail", "rail/thumb", 50.0),
            ] {
                let start = rt.presented(thumb).unwrap().0[0];
                let (x, y) = rt.find(key).unwrap();
                rt.pointer_down(x, y);
                if key == "toggle" {
                    rt.pointer_up(x, y);
                }
                rt.frame(0.0);
                rt.frame(0.04);
                let dx = rt.presented(thumb).unwrap().0[0] - start;
                if reduced {
                    assert!((dx - travel).abs() < 0.01, "{key} {dx}");
                } else {
                    assert!(0.0 < dx && dx < travel, "{key} {dx}");
                }
                if key == "rail" {
                    rt.pointer_move(x + 37.0, y);
                    rt.frame(0.0);
                    assert!((rt.presented(thumb).unwrap().0[0] - start - 87.0).abs() < 0.01);
                    rt.pointer_up(x + 37.0, y);
                    rt.frame(0.0);
                }
                rt.settle_all();
                rt.frame(0.0);
            }
        }
    }

    fn phone_runtime(reduced: bool) -> Runtime<State> {
        let mut s = State::default();
        crate::fixtures::bot_list(&mut s);
        let mut rt = Runtime::new(s, crate::view::view, (390.0, 810.0), Env::new(false, 1.0));
        rt.set_system_reduced_motion(reduced);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    #[test]
    fn phone_tab_switch_replaces_the_pane_and_preserves_the_bar() {
        for reduced in [false, true] {
            let mut rt = phone_runtime(reduced);
            let bar = rt.presented("tab-bar").unwrap();
            let first = rt.presented("tab-bots").unwrap().0[0];
            let second = rt.presented("tab-widgets").unwrap().0[0];
            for key in ["tab-widgets", "tab-bots"] {
                let (x, y) = rt.find(key).unwrap();
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                rt.frame(0.0);
                rt.frame(0.05);
                let panes: Vec<_> = rt
                    .elements()
                    .into_iter()
                    .filter(|e| {
                        e.key
                            .as_deref()
                            .is_some_and(|key| key.starts_with("island-pane-"))
                    })
                    .collect();
                assert_eq!(panes.len(), 1);
                assert!(!panes[0].exiting);
                assert_eq!(panes[0].opacity, 1.0);
                let shelf = rt.presented("island-shelf");
                if key == "tab-widgets" {
                    let ([_, y, _, h], opacity) = shelf.unwrap();
                    assert_eq!(opacity, 1.0);
                    assert!(
                        panes[0].rect[1] >= y + h - 0.5,
                        "the widget title overlaps bookmarks"
                    );
                } else {
                    assert!(shelf.is_none());
                }
                assert_eq!(bar, rt.presented("tab-bar").unwrap());
                let now = rt.presented("selection-mobile-nav").unwrap().0[0];
                if reduced {
                    assert_eq!(now, rt.presented(key).unwrap().0[0]);
                } else {
                    assert!(first < now && now < second, "{first} {now} {second}");
                }
                let pane = panes[0].key.as_deref().unwrap();
                let x = panes[0].rect[0];
                rt.settle_all();
                rt.frame(0.0);
                if let Some(([left, ..], _)) = shelf {
                    let finish = rt.presented("island-shelf").unwrap().0[0];
                    assert_eq!(left > finish, !reduced);
                }
                let end = rt.presented(pane).unwrap().0[0];
                if reduced {
                    assert_eq!(x, end);
                } else if key == "tab-widgets" {
                    assert!(x > end, "{pane} should slide in from the right");
                } else {
                    assert!(x < end, "{pane} should slide in from the left");
                }
            }
        }
    }

    #[test]
    fn market_sheet_page_moves_with_its_content_already_visible() {
        for reduced in [false, true] {
            let mut rt = chat_runtime(reduced);
            rt.update(|s, _| {
                crate::view::market::sheet::open(s, crate::view::market::sheet::APPS);
            });
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            rt.update(|s, tx| {
                crate::view::market::sheet::open(s, crate::view::market::sheet::ASSISTANTS);
                tx.animated();
            });
            rt.frame(0.0);
            rt.frame(0.04);
            let (during, opacity) = rt.presented("market-scroll-assistants").unwrap();
            assert_eq!(opacity, 1.0);
            assert_eq!(rt.presented("starter-template-daily-brief").unwrap().1, 1.0);
            rt.settle_all();
            rt.frame(0.0);
            let (end, _) = rt.presented("market-scroll-assistants").unwrap();
            if reduced {
                assert_eq!(during, end);
            } else {
                assert!(during[1] > end[1]);
            }
        }
    }

    #[test]
    fn sidebar_highlight_can_reverse_without_moving_the_controls() {
        for reduced in [false, true] {
            let mut rt = chat_runtime(reduced);
            rt.update(|s, _| s.panel = Some("settings".into()));
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let target = "selection-nav-settings";
            let start = rt.presented("settings-settings").unwrap().0;
            let end = rt.presented("settings-storage").unwrap().0;
            assert_eq!(rt.presented(target).unwrap().0, start);
            for (key, expected) in [("settings-storage", end), ("settings-settings", start)] {
                let (x, y) = rt.find(key).unwrap();
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                rt.frame(0.0);
                rt.frame(0.05);
                let (rect, alpha) = rt.presented(target).unwrap();
                assert_eq!(alpha, 1.0);
                assert_eq!(rt.presented(key).unwrap().0, expected);
                assert!(
                    !rt.elements()
                        .iter()
                        .any(|e| e.exiting && e.path.contains("/settings-navigation/"))
                );
                if reduced {
                    assert_eq!(rect, expected);
                } else {
                    assert!(rect[1] > start[1] && rect[1] < end[1], "{key}: {rect:?}");
                }
            }
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(rt.presented(target).unwrap().0, start);
            assert_eq!(rt.state.panel.as_deref(), Some("settings"));
        }
    }

    #[test]
    fn a_vertical_drag_keeps_the_lens_and_hides_the_selection_across_gaps() {
        for reduced in [false, true] {
            let mut rt = chat_runtime(reduced);
            rt.update(|s, _| s.panel = Some("settings".into()));
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            let (x, y) = rt.find("settings-settings").unwrap();
            let (_, next) = rt.find("settings-appearance").unwrap();
            let (_, third) = rt.find("settings-providers").unwrap();
            let first_gap = (y + next) * 0.5;
            let second_gap = (next + third) * 0.5;
            rt.pointer_down(x, y);
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            for at in [
                first_gap, next, second_gap, third, second_gap, next, first_gap,
            ] {
                rt.pointer_move(x, at);
                rt.frame(1. / 60.);
                assert!(rt.find("selection-nav-settings").is_none(), "at {at}");
                assert!(rt.presented("tab-lens").is_some(), "at {at}");
                assert_eq!(rt.state.panel.as_deref(), Some("settings"));
            }
            // A gap can keep the glass lifted without becoming a drop target.
            rt.pointer_up(x, first_gap);
            rt.frame(0.);
            assert!(rt.presented("selection-nav-settings").is_some());
            assert!(
                !rt.elements()
                    .iter()
                    .any(|e| e.key.as_deref() == Some("tab-lens"))
            );
            rt.settle_all();
            rt.frame(0.);
            assert_eq!(rt.state.panel.as_deref(), Some("settings"));
            assert!(rt.presented("tab-lens").is_none());
            assert!(rt.presented("selection-nav-settings").is_some());
        }
    }

    #[test]
    fn vertical_pages_leave_swipes_to_the_menu_and_select_after_a_touch_hold() {
        use rune::TouchPhase::{Ended, Moved, Started};
        for reduced in [false, true] {
            let mut rt = phone_runtime(reduced);
            rt.set_viewport((390., 500.), 1.);
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            let (x, y) = rt.find("tab-me").unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            let (x, y) = rt.find("settings-mail").unwrap();
            rt.touch(1, Started, x, y, 0.);
            rt.frame(0.);
            rt.touch(1, Moved, x, y - 40., 0.05);
            rt.frame(0.05);
            rt.touch(1, Moved, x, y - 80., 0.10);
            rt.frame(0.05);
            rt.touch(1, Ended, x, y - 80., 0.21);
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            assert!(rt.state.lens.is_none());
            assert!(rt.find("settings-page-index").is_some());
            let (x, scrolled) = rt.find("settings-mail").unwrap();
            assert!(scrolled < y);
            let (px, py) = rt.find("settings-appearance").unwrap();
            rt.touch(2, Started, x, scrolled, 1.);
            rt.frame(0.);
            assert!(rt.state.lens.is_none());
            rt.frame(0.55);
            rt.frame(0.);
            assert!(rt.presented("tab-lens").is_some());
            rt.touch(2, Moved, px, py, 1.6);
            rt.frame(0.);
            assert!(rt.find("settings-page-index").is_some());
            rt.touch(2, Ended, px, py, 1.7);
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            assert!(rt.state.lens.is_none());
            assert_eq!(rt.state.panel.as_deref(), Some("appearance"));
        }
    }

    #[test]
    fn opening_phone_settings_does_not_crossfade_two_lists_of_text() {
        for reduced in [false, true] {
            let mut rt = phone_runtime(reduced);
            let (x, y) = rt.find("tab-me").unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
            rt.frame(0.04);
            let (during, opacity) = rt.presented("settings-page-index").unwrap();
            assert_eq!(opacity, 1.0);
            assert_eq!(rt.presented("settings-appearance").unwrap().1, 1.0);
            rt.settle_all();
            rt.frame(0.0);
            let end = rt.presented("settings-page-index").unwrap().0;
            assert_eq!(during[2..], end[2..]);
            assert_eq!(during[1] > end[1], !reduced);
        }
    }

    #[test]
    fn the_side_panel_s_keys_share_one_travelling_face_and_stay_where_they_are() {
        for reduced in [false, true] {
            let mut s = State::default();
            crate::fixtures::chat_gallery(&mut s);
            s.chat_side = true;
            s.developer = true;
            let mut rt = Runtime::new(s, crate::view::view, (1380., 850.), Env::new(false, 1.));
            rt.set_system_reduced_motion(reduced);
            rt.frame(0.);
            for (key, page) in [
                ("chat-side-tab-changes", "chat-side-pane-Changes"),
                ("chat-side-toggle", "chat-side-pane-Overview"),
            ] {
                rt.settle_all();
                rt.frame(0.);
                let (x, y) = rt.find(key).unwrap();
                let bar = rt.presented("chat-tools").unwrap();
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                rt.frame(0.);
                rt.frame(0.04);
                let during = rt.presented(page).unwrap();
                let face = rt.presented("selection-chat-tools").unwrap().0;
                rt.settle_all();
                rt.frame(0.);
                let end = rt.presented(page).unwrap();
                assert_eq!(rt.presented("chat-tools").unwrap(), bar);
                let there = rt.presented("selection-chat-tools").unwrap().0;
                assert_eq!(there, rt.presented(key).unwrap().0);
                assert_eq!(face != there, !reduced, "{key}: {face:?} {there:?}");
                assert_eq!(during.1, 1.);
                assert_eq!(
                    during.0[0] != end.0[0],
                    !reduced,
                    "{key}: {during:?} {end:?}"
                );
            }
        }
    }

    #[test]
    fn desktop_bot_settings_switches_pages_with_stationary_rail_and_intact_chat_side_tabs() {
        let mut s = State::default();
        crate::fixtures::chat_gallery(&mut s);
        s.chat_side = true;
        s.developer = true;
        let mut rt = Runtime::new(s, crate::view::view, (1380.0, 850.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);

        let (x, y) = rt.find("bot-side-settings").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);

        assert!(rt.find("chat-tools").is_some());
        let nav = rt.presented("bot-details-nav").unwrap();
        let previous = rt.presented("settings-page-bot-profile").unwrap().0;

        let (x, y) = rt.find("bot-tab-access").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.frame(0.04);

        let (page, opacity) = rt.presented("settings-page-bot-access").unwrap();
        assert_eq!(rt.presented("bot-details-nav").unwrap(), nav);
        assert!(rt.find("settings-page-bot-profile").is_none());
        assert!(rt.find("chat-tools").is_some());
        assert_eq!(opacity, 1.0);
        assert!(page[1] > previous[1]);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(
            rt.presented("settings-page-bot-access").unwrap().0,
            previous
        );
    }

    #[test]
    fn desktop_settings_moves_only_the_incoming_page() {
        for reduced in [false, true] {
            let mut rt = chat_runtime(reduced);
            rt.update(|s, _| s.panel = Some("settings".into()));
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let nav = rt.presented("settings-navigation").unwrap();
            let previous = rt.presented("settings-page-settings").unwrap().0;
            let (x, y) = rt.find("settings-appearance").unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
            rt.frame(0.04);
            let (page, opacity) = rt.presented("settings-page-appearance").unwrap();
            assert_eq!(rt.state.panel.as_deref(), Some("appearance"));
            assert_eq!(rt.presented("settings-navigation").unwrap(), nav);
            assert!(rt.find("settings-page-settings").is_none());
            assert_eq!(opacity, 1.0);
            if reduced {
                assert_eq!(page, previous);
            } else {
                assert!(page[1] > previous[1]);
            }
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(
                rt.presented("settings-page-appearance").unwrap().0,
                previous
            );
        }
    }

    #[test]
    fn only_a_new_pin_animates_its_avatar_and_the_tile_is_ready_to_click() {
        for reduced in [false, true] {
            let mut rt = chat_runtime(reduced);
            rt.update(|s, tx| {
                s.bots_loaded = true;
                s.bots[0]["pinned"] = true.into();
                tx.animated();
            });
            rt.frame(0.0);
            rt.frame(0.04);
            assert_eq!(rt.presented("pinned-avatar-alpha").unwrap().1, 1.0);
            rt.update(|s, tx| {
                s.bots[1]["pinned"] = true.into();
                tx.animated();
            });
            rt.frame(0.0);
            rt.frame(0.04);
            assert_eq!(rt.presented("pinned-avatar-alpha").unwrap().1, 1.0);
            let opacity = rt.presented("pinned-avatar-beta").unwrap().1;
            if reduced {
                assert_eq!(opacity, 1.0);
            } else {
                assert!(opacity < 1.0);
            }
            let (x, y) = rt.find("bot-beta").unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
            assert_eq!(rt.state.selected.as_deref(), Some("beta"));
        }
    }

    #[test]
    fn flow_lights_stay_in_opposite_corners_through_both_cycles() {
        for (width, height) in [(390., 844.), (1180., 800.), (3440., 1380.)] {
            let state = State {
                glass_mode: "flow".into(),
                colour_theme: "#c63535".into(),
                ..State::default()
            };
            let mut rt = Runtime::new(
                state,
                |s, cx| {
                    let (w, h) = cx.window_size();
                    s.motion.observe(w, true, false);
                    crate::theme::aurora(s, &crate::theme::with_system(s, false), w, h)
                },
                (width, height),
                Env::new(false, 1.),
            );
            rt.frame(0.);
            let bounds = |rt: &Runtime<State>| {
                ["aurora-0", "aurora-1"].map(|key| {
                    rt.elements()
                        .into_iter()
                        .find(|e| e.key.as_deref() == Some(key))
                        .unwrap()
                        .rect
                })
            };
            let corners = bounds(&rt);
            let [[x, y, w, h], [right, bottom, rw, rh]] = corners;
            assert_eq!([x, y], [0., 0.]);
            assert!(w < width && h < height && right > 0. && bottom > 0.);
            assert!((right + rw - width).abs() < 1. && (bottom + rh - height).abs() < 1.);
            for time in [0., 9., 18., 27., 36., 54., 108.] {
                rt.state.motion.step(time, true);
                rt.frame(0.);
                assert_eq!(bounds(&rt), corners);
            }
        }
    }

    #[test]
    fn the_first_themes_flow_lights_the_page_and_wakes_the_glass_compositor() {
        let state = State {
            glass_mode: "flow".into(),
            ..State::default()
        };
        let mut rt = Runtime::new(
            state,
            |s, _| crate::theme::aurora(s, &crate::theme::with_system(s, false), 500., 400.),
            (500., 400.),
            Env::new(false, 1.),
        );
        rt.state.motion.observe(500., true, false);
        rt.state.motion.step(0., true);
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        assert!(rt.find("aurora-0").is_some() && rt.find("aurora-1").is_some());
        assert!(!rt.live_pending());
        rt.state.motion.step(1. / HZ, true);
        assert!(rt.live_pending());
    }

    #[test]
    fn only_fifteen_samples_are_requested_per_second_at_sixty_hz() {
        let mut s = MotionState::default();
        s.observe(1180.0, true, false);
        let mut wakes = 0;
        let mut changes = 0;
        s.step(0., true);
        let mut previous = s.glow[0].get();
        for frame in 1..=60 {
            if s.step(frame as f64 / 60.0, true).is_some() {
                wakes += 1;
            }
            let current = s.glow[0].get();
            if current != previous {
                changes += 1;
            }
            previous = current;
        }
        assert_eq!(wakes, 15);
        assert_eq!(changes, 15);
    }
    #[test]
    fn corner_light_is_bounded_and_smooth_across_every_step_and_loop() {
        let mut s = MotionState::default();
        s.observe(1000.0, true, false);
        let mut previous = [RESTING_GLOW; 2];
        for tick in 0..=1620 {
            s.step(tick as f64 / HZ, true);
            for (i, steps) in STEPS.into_iter().enumerate() {
                let current = s.glow[i].get();
                assert!((0.6..=1.).contains(&current));
                assert!((current - previous[i]).abs() < 0.003);
                if tick % steps == 0 {
                    assert_eq!(current, RESTING_GLOW);
                }
                previous[i] = current;
            }
        }
    }

    #[test]
    fn primary_button_band_keeps_its_own_period() {
        let mut s = MotionState::default();
        s.observe(1000.0, true, false);
        s.step(0., true);
        // flow.css ui-flow: the primary keys' band crosses one tile in 9s.
        s.step(54.0 + 4.5, true);
        assert!((band().get()[0] + BAND_TILE / 2.0).abs() < BAND_TILE / BAND_STEPS as f32);
        s.step(63.0, true);
        assert_eq!(band().get(), [-BAND_TILE, 0.0]);
        s.observe(1000.0, true, true);
        s.step(64.0, true);
        assert_eq!(band().get(), [0.0, 0.0]);
    }
    #[test]
    fn hidden_reduce_motion_and_disabled_surfaces_do_not_schedule_animation() {
        let mut s = MotionState::default();
        s.observe(1000.0, true, false);
        s.step(0.0, true);
        s.step(0.5, true);
        let before = s.glow[0].get();
        assert_ne!(before, RESTING_GLOW);
        assert!(s.step(1.0, false).is_none());
        assert_eq!(before, s.glow[0].get());
        s.observe(1000.0, true, true);
        assert!(s.step(2.0, true).is_none());
        assert_eq!(s.glow[0].get(), RESTING_GLOW);
        s.observe(1000.0, false, false);
        assert!(s.step(3.0, true).is_none());
    }

    #[test]
    fn a_fifteen_hz_background_does_not_throttle_sixty_input_commits() {
        let mut s = State {
            fixture: true,
            ready: true,
            selected: Some("motion-test".into()),
            ..State::default()
        };
        s.bots = vec![json!({"id":"motion-test","name":"合成助手","provider":"codex"})];
        s.boot = json!({"_rune_fixture_animation":true});
        let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
        for _ in 0..4 {
            rt.frame(0.0);
        }
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt.find("composer-input/scroll/input").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        let before = rt.stats.commits;
        for frame in 0..60 {
            rt.update_if(move |s, tx| poll(s, frame as f64 / 60.0, tx));
            rt.ime(Ime::Commit("中".into()));
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.state.composer.text.chars().count(), 60);
        assert_eq!(rt.stats.commits - before, 60);
    }

    #[test]
    fn anchor_cache_caps_entries_and_evicts_oldest() {
        let motion = MotionState::default();
        for i in 0..(MAX_ANCHORS + 16) {
            motion.record_anchor(&format!("anchor-{i}"), [i as f32, 0.0, 20.0, 20.0]);
        }
        assert_eq!(motion.anchors.borrow().rects.len(), MAX_ANCHORS);
        assert!(motion.anchor("anchor-0").is_none());
        assert!(motion.anchor("anchor-15").is_none());
        assert!(motion.anchor("anchor-16").is_some());
        assert!(
            motion
                .anchor(&format!("anchor-{}", MAX_ANCHORS + 15))
                .is_some()
        );
    }

    #[test]
    fn mounted_anchors_survive_eviction_of_unmounted_churn() {
        let motion = MotionState::default();
        motion.mark_mounted_anchor("settings-entry");
        motion.record_anchor("settings-entry", [16.0, 792.0, 36.0, 36.0]);
        for i in 0..(MAX_ANCHORS * 3) {
            motion.record_anchor(&format!("msg-{i}"), [400.0, i as f32, 24.0, 24.0]);
        }
        assert_eq!(
            motion.anchor("settings-entry"),
            Some([16.0, 792.0, 36.0, 36.0])
        );
        assert!(motion.anchors.borrow().rects.len() <= MAX_ANCHORS + 1);
        assert!(motion.anchor("msg-0").is_none());
    }

    #[test]
    fn owner_menu_remains_usable_when_the_avatar_disappears_on_resize() {
        for (width, reduced) in [(760., false), (390., true)] {
            let mut rt = chat_runtime(reduced);
            rt.set_viewport((761., 800.), 1.);
            rt.frame(0.);
            rt.settle_all();
            let (x, y) = rt.find("settings-entry").unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.);
            rt.settle_all();
            assert!(rt.find("owner-menu-settings").is_some());

            rt.set_viewport((width, 800.), 1.);
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            assert!(rt.find("settings-entry").is_none());
            let nodes = rt.accessibility_tree().nodes;
            assert!(!nodes.iter().any(|(_, node)| {
                node.author_id() == Some("menu-layer")
                    && node.role() == rune::rune_a11y::Role::Button
            }));
            let (x, y) = rt.find("owner-menu-settings").unwrap();
            assert!(x > 0. && x < width && y > 0. && y < 800.);
            if width == 760. {
                rt.update(|_, tx| tx.focus("owner-menu-settings", true));
                rt.frame(0.);
                rt.key(rune::Key::Enter.into());
            } else {
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
            }
            rt.frame(0.);
            assert_eq!(rt.state.panel.as_deref(), Some("settings"));
        }
    }

    #[test]
    fn owner_menu_stays_anchored_to_avatar_after_many_ephemeral_anchors() {
        let mut state = State::default();
        crate::fixtures::chat(&mut state);
        let mut rt = Runtime::new(
            state,
            crate::view::view,
            (1280.0, 860.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let (avatar_x, avatar_y) = rt.find("settings-entry").expect("avatar button mounted");
        let [rail_left, _, rail_width, _] = rt.presented("island-shelf").unwrap().0;
        assert_eq!(avatar_x, rail_left + rail_width * 0.5);
        assert!(avatar_y > rt.find("island-add").unwrap().1);

        // Simulate hundreds of scrolled-off message/tool anchors recorded during a long chat.
        for i in 0..(MAX_ANCHORS + 128) {
            rt.state
                .motion
                .record_anchor(&format!("ephemeral-msg-{i}"), [600.0, 200.0, 24.0, 24.0]);
        }
        // Commit a fresh view frame (without resizing the window, so settings-entry does not move).
        rt.pointer_down(avatar_x, avatar_y);
        rt.pointer_up(avatar_x, avatar_y);
        rt.frame(0.0);

        assert_eq!(rt.state.panel.as_deref(), Some("owner-menu"));
        for _ in 0..30 {
            rt.frame(1. / 60.);
        }
        let (menu_x, menu_y) = rt
            .find("owner-menu-settings")
            .expect("owner menu item rendered");
        // The menu starts immediately beside the avatar and leaves the other keys visible.
        let [left, top, _, _] = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("workbench-menu"))
            .unwrap()
            .rect;
        assert_eq!((left, top), (rail_left + rail_width + 6., avatar_y - 16.));
        assert!(
            menu_x > left && menu_x < left + 160. && menu_y > avatar_y,
            "owner menu drifted away from avatar to ({menu_x}, {menu_y})"
        );
    }
}
