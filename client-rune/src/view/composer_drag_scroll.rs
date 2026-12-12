//! Auto-scroll while drag-selecting text that overflows the chat composer or conversation list.
//!
//! Rune's `text_input` and `selectable` drag selection update selection endpoints on pointer moves
//! without scrolling their ancestor scroll viewport. When long text overflows `composer-input/scroll`
//! (or `chat-scroll`), dragging near or past the top/bottom edge smoothly scrolls the viewport and
//! keeps extending the composer selection even while the pointer is held still outside the edge.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use std::ops::Range;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use std::time::Duration;

use crate::model::State;

/// Key path of the composer's vertical scroll viewport (`composer-input` -> `auto_grow`'s `"scroll"`).
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub(crate) const COMPOSER_SCROLL_KEY: &str = "composer-input/scroll";
/// Key of the conversation timeline's vertical scroll viewport.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub(crate) const CHAT_SCROLL_KEY: &str = "chat-scroll";

/// Inner rim height (in layout points) where composer drag-scroll starts gently before leaving the box.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const COMPOSER_EDGE_INSET: f32 = 10.0;
/// Inner rim height (in layout points) for the taller conversation timeline viewport.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const CHAT_EDGE_INSET: f32 = 24.0;
/// Right-hand gutter (layout points) reserved for the scrollbar inside `composer-input/scroll`
/// so scrollbar thumb drags never engage text drag-scroll.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const SCROLLBAR_GUTTER: f32 = 14.0;
/// Minimum pointer travel (layout points) from the press origin before in-box edge scroll engages,
/// preventing plain clicks, double/triple-clicks, and Shift+clicks in the 10pt rim from misfiring.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const DRAG_THRESHOLD: f32 = 4.0;
/// Minimum scroll speed (layout pt/s) right as the pointer enters the inner rim.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const COMPOSER_MIN_SPEED: f32 = 45.0;
/// Scroll speed (layout pt/s) right at the viewport boundary.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const COMPOSER_EDGE_SPEED: f32 = 135.0;
/// Additional speed (layout pt/s per layout point outside the viewport) for composer drag-scroll.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const COMPOSER_OUTSIDE_GAIN: f32 = 6.5;
/// Maximum scroll speed (layout pt/s) for composer drag-scroll.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const COMPOSER_MAX_SPEED: f32 = 960.0;

/// Minimum scroll speed (layout pt/s) at the inner rim of `chat-scroll`.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const CHAT_MIN_SPEED: f32 = 70.0;
/// Scroll speed (layout pt/s) right at the boundary of `chat-scroll`.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const CHAT_EDGE_SPEED: f32 = 180.0;
/// Additional speed (layout pt/s per layout point outside `chat-scroll`).
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const CHAT_OUTSIDE_GAIN: f32 = 8.0;
/// Maximum scroll speed (layout pt/s) for `chat-scroll`.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const CHAT_MAX_SPEED: f32 = 1280.0;

/// Cap per-frame integration step so a frame hitch never jumps across the whole draft.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const MAX_STEP_SECONDS: f32 = 0.05;
/// Default frame step used on the very first drag-move tick before a prior timestamp exists.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const INITIAL_STEP_SECONDS: f32 = 1.0 / 60.0;
/// Crisp critically damped spring used to glide drag-scroll smoothly without per-frame instant jumps.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const DRAG_SCROLL_SPRING: rune::Spring = rune::Spring::new(0.14, 0.0);
/// Lookahead horizon (seconds) for the drag-scroll glide target ahead of the current offset.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const GLIDE_LOOKAHEAD_SECONDS: f32 = 0.09;
/// Horizon after which a non-held (Linux) bounded spring glide has naturally settled.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const LINUX_GLIDE_SETTLE_SECONDS: f64 = 0.35;
/// Minimum interval (seconds) between view-committing focus advances while holding still at an edge,
/// keeping scroll frames free of excessive view commits while sweeping the selection smoothly.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const FOCUS_COMMIT_INTERVAL: f64 = 0.085;
/// Maximum consecutive ticks with zero scroll progress before self-terminating an active auto-scroll
/// so an unmounted/clamped viewport can never spin `wake_after(Duration::ZERO)` indefinitely.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const MAX_STALL_TICKS: u8 = 4;

/// Live geometry and drag-selection auto-scroll state owned by [`State`].
#[derive(Clone)]
pub(crate) struct DragScrollState {
    /// Drawn rect `[x, y, w, h]` of `composer-input/scroll` in window points.
    pub(crate) composer_rect: rune::Live<[f32; 4]>,
    /// `[offset_y, max_y, viewport_h, drawn_h]` of `composer-input/scroll` in layout points.
    pub(crate) composer_scroll: rune::Live<[f32; 4]>,
    /// `[line_height, font_size, zoom, _]` for the composer editor, updated during view build.
    pub(crate) composer_metrics: rune::Live<[f32; 4]>,
    /// Drawn rect `[x, y, w, h]` of `chat-scroll` in window points.
    pub(crate) chat_rect: rune::Live<[f32; 4]>,
    /// `[offset_y, max_y, viewport_h, drawn_h]` of `chat-scroll` in layout points.
    pub(crate) chat_scroll: rune::Live<[f32; 4]>,
    /// True while a mouse press that started inside `composer-input` text area is held down.
    pub(crate) composer_active: bool,
    /// True while Rune reports an active drag selection inside `messages` (`chat-scroll`).
    pub(crate) chat_active: bool,
    /// Latest pointer position `[window_x, window_y]` in window points.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    pointer: Option<[f32; 2]>,
    /// Monotonic counter bumped on each pointer move event.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    pointer_move_seq: u64,
    /// Last `pointer_move_seq` consumed by `poll`.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    processed_move_seq: u64,
    /// Last observed hardware primary-button state (`desktop::primary_pointer_down_known`).
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    was_down: bool,
    /// Window coordinates where the current composer press-down originated.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    composer_press_origin: Option<[f32; 2]>,
    /// True once a composer press has moved past [`DRAG_THRESHOLD`] or left `composer_rect` vertically.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    composer_drag_confirmed: bool,
    /// Previous `(text_len, anchor, focus)` snapshot for detecting pointer-driven selection moves.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    last_selection: Option<(usize, usize, usize)>,
    /// Suppresses treating the next selection change as a pointer drag (set on keys/edits/paste).
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    key_or_edit_suppress: bool,
    /// Previous `poll` clock timestamp (seconds) while an edge auto-scroll is running.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    last_tick: Option<f64>,
    /// Previous `poll` clock timestamp (seconds) for Linux pointer-move-only elapsed `dt`.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    last_move_tick: Option<f64>,
    /// Consecutive pointer-driven focus moves inside the composer rim on platforms without OS polling.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    linux_rim_moves: u8,
    /// Last `poll` timestamp when stationary edge-hold committed a composer focus update.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    last_focus_commit: Option<f64>,
    /// Last observed `composer-input/scroll` offset used to track actual scrolled distance.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    last_composer_offset: f32,
    /// True while a composer drag-scroll glide is in flight so stop/release halts it cleanly.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    composer_gliding: bool,
    /// True when the active composer glide was driven by a held primary button (`composer_held`),
    /// so release or moving back inside the box cancels it immediately.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    composer_held_glide: bool,
    /// Timestamp when the most recent composer glide target was issued.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    composer_glide_started: Option<f64>,
    /// True while a `chat-scroll` drag-scroll glide is in flight so stop/release halts it cleanly.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    chat_gliding: bool,
    /// Fractional visual-line accumulator for smooth focus stepping while holding still at an edge.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    focus_line_accum: f32,
    /// Direction (`+1` down, `-1` up) of the most recent stationary composer edge scroll.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    last_scroll_dir: i32,
    /// Consecutive composer auto-scroll ticks with no observed offset change.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    composer_stall_ticks: u8,
    /// Baseline `composer_scroll[0]` for detecting stalled composer auto-scroll.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    composer_stall_offset: f32,
    /// Consecutive chat auto-scroll ticks with no observed offset change.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    chat_stall_ticks: u8,
    /// Baseline `chat_scroll[0]` for detecting stalled chat auto-scroll.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    chat_stall_offset: f32,
}

impl Default for DragScrollState {
    fn default() -> Self {
        Self {
            composer_rect: rune::Live::new([0.0; 4]),
            composer_scroll: rune::Live::new([0.0; 4]),
            composer_metrics: rune::Live::new([22.5, 15.0, 1.0, 0.0]),
            chat_rect: rune::Live::new([0.0; 4]),
            chat_scroll: rune::Live::new([0.0; 4]),
            composer_active: false,
            chat_active: false,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            pointer: None,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            pointer_move_seq: 0,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            processed_move_seq: 0,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            was_down: false,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            composer_press_origin: None,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            composer_drag_confirmed: false,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            last_selection: None,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            key_or_edit_suppress: false,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            last_tick: None,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            last_move_tick: None,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            linux_rim_moves: 0,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            last_focus_commit: None,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            last_composer_offset: 0.0,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            composer_gliding: false,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            composer_held_glide: false,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            composer_glide_started: None,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            chat_gliding: false,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            focus_line_accum: 0.0,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            last_scroll_dir: 0,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            composer_stall_ticks: 0,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            composer_stall_offset: 0.0,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            chat_stall_ticks: 0,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            chat_stall_offset: 0.0,
        }
    }
}

impl DragScrollState {
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    fn clear_composer(&mut self) {
        self.composer_active = false;
        self.composer_press_origin = None;
        self.composer_drag_confirmed = false;
        self.linux_rim_moves = 0;
        self.focus_line_accum = 0.0;
        self.last_scroll_dir = 0;
        self.composer_stall_ticks = 0;
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    fn clear_chat(&mut self) {
        self.chat_active = false;
        self.chat_stall_ticks = 0;
    }

    /// Records keyboard or text-mutation activity so Rune's own `follow_caret` stays in charge
    /// and any stuck composer or chat drag-scroll stops immediately.
    pub(crate) fn note_key_or_edit(&mut self) {
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        {
            self.key_or_edit_suppress = true;
            self.clear_composer();
            self.clear_chat();
            self.last_tick = None;
            self.last_move_tick = None;
            self.last_focus_commit = None;
            self.composer_gliding = false;
            self.composer_held_glide = false;
            self.composer_glide_started = None;
            self.chat_gliding = false;
        }
    }

    /// Clears active drag-scroll state (on window blur, window close, or chat/thread switch).
    pub(crate) fn reset(&mut self) {
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        {
            self.pointer = None;
            self.was_down = false;
            self.clear_composer();
            self.clear_chat();
            self.last_selection = None;
            self.last_tick = None;
            self.last_move_tick = None;
            self.last_focus_commit = None;
            self.composer_gliding = false;
            self.composer_held_glide = false;
            self.composer_glide_started = None;
            self.chat_gliding = false;
        }
        #[cfg(any(target_os = "ios", target_os = "android"))]
        {
            self.composer_active = false;
            self.chat_active = false;
        }
    }
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn drag_blocked(s: &State) -> bool {
    s.panel.is_some()
        || s.selected.is_none()
        || crate::view::has_blocking_overlay(s)
        || s.onboarding.active()
        || s.fatal.is_some()
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn composer_blocked(s: &State) -> bool {
    drag_blocked(s)
        || s.composer_drag_height.is_some()
        || s.composer.preedit().is_some()
        || super::conversation::archived(s)
}

/// Observes a window pointer move so `poll` has up-to-date coordinates and press origin.
pub(crate) fn pointer_move(_s: &mut State, _point: [f32; 2], _down_known: Option<bool>) {
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let chat_blocked = drag_blocked(_s);
        let comp_blocked = composer_blocked(_s);
        let st = &mut _s.composer_drag_scroll;
        let prev_point = st.pointer;
        st.pointer = Some(_point);
        st.pointer_move_seq = st.pointer_move_seq.wrapping_add(1);
        let rect = st.composer_rect.get();
        let zoom = st.composer_metrics.get()[2].max(0.5);

        if chat_blocked {
            st.clear_composer();
            st.clear_chat();
            st.was_down = _down_known.unwrap_or(false);
            return;
        }
        if comp_blocked {
            st.clear_composer();
        }

        match _down_known {
            Some(true) => {
                if !st.was_down {
                    // Only treat a press as starting in the composer when the press origin itself
                    // lies inside the composer text area (excluding the scrollbar gutter). Never
                    // activate when a press started outside and swept into the box.
                    let origin = prev_point.unwrap_or(_point);
                    if !comp_blocked && point_in_composer_text(origin, rect, zoom) {
                        st.composer_active = true;
                        st.composer_press_origin = Some(origin);
                        st.composer_drag_confirmed =
                            drag_crossed_threshold(origin, _point, rect, zoom);
                        st.focus_line_accum = 0.0;
                        st.composer_stall_ticks = 0;
                    }
                } else if st.composer_active
                    && !st.composer_drag_confirmed
                    && let Some(origin) = st.composer_press_origin
                    && drag_crossed_threshold(origin, _point, rect, zoom)
                {
                    st.composer_drag_confirmed = true;
                }
                st.was_down = true;
            }
            Some(false) => {
                st.clear_composer();
                st.clear_chat();
                st.was_down = false;
            }
            None => {
                st.was_down = false;
            }
        }
    }
}

/// Tracks whether a Rune selectable-text drag is currently active inside `messages` (`chat-scroll`).
pub(crate) fn selection_change(
    _s: &mut State,
    _change: &rune::SelectionChange,
    _tx: &mut rune::Tx,
) {
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let in_messages = _change.selection().is_some_and(|selection| {
            selection
                .texts()
                .iter()
                .any(|t| t.is_selected() && t.path().split('/').any(|part| part == "messages"))
        });
        let released = crate::desktop::primary_pointer_down_known() == Some(false);
        let active = _change.dragging() && in_messages && !drag_blocked(_s) && !released;
        _s.composer_drag_scroll.chat_active = active;
        _s.composer_drag_scroll.chat_stall_ticks = 0;
        if !active && !_s.composer_drag_scroll.composer_active {
            _s.composer_drag_scroll.last_tick = None;
        }
        if active {
            _tx.wake_after(Duration::ZERO);
        }
    }
}

/// Resets drag-scroll tracking when the window loses focus.
pub(crate) fn reset(s: &mut State) {
    s.composer_drag_scroll.reset();
}

/// Drives smooth vertical auto-scroll during drag-selection in `composer-input/scroll` and
/// `chat-scroll`. Returns `true` when `s.composer` selection was extended so the view re-renders.
pub(crate) fn poll(_s: &mut State, _time: f64, _tx: &mut rune::Tx) -> bool {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        false
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        poll_desktop(_s, _time, _tx)
    }
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn poll_desktop(s: &mut State, time: f64, tx: &mut rune::Tx) -> bool {
    let down_known = crate::desktop::primary_pointer_down_known();
    let down = down_known.unwrap_or(false);
    let chat_blocked = drag_blocked(s);
    let comp_blocked = composer_blocked(s);

    let current_sel = (s.composer.text.len(), s.composer.anchor, s.composer.focus);
    let prev_sel = s.composer_drag_scroll.last_selection;
    let fresh_move =
        s.composer_drag_scroll.pointer_move_seq != s.composer_drag_scroll.processed_move_seq;
    s.composer_drag_scroll.processed_move_seq = s.composer_drag_scroll.pointer_move_seq;
    let suppressed = std::mem::take(&mut s.composer_drag_scroll.key_or_edit_suppress);

    let rect = s.composer_drag_scroll.composer_rect.get();
    let zoom = s.composer_drag_scroll.composer_metrics.get()[2].max(0.5);

    // On platforms without OS button polling (Linux), detect drag selection strictly when the
    // pointer moved, a non-empty selection exists, the anchor stayed pinned, and the focus moved
    // (ruling out plain clicks, double/triple-clicks, and keyboard selection).
    let raw_drag_sel_move = !comp_blocked
        && s.composer.focused
        && !suppressed
        && fresh_move
        && current_sel.1 != current_sel.2
        && prev_sel.is_some_and(|(len, anchor, focus)| {
            len == current_sel.0 && anchor == current_sel.1 && focus != current_sel.2
        });

    let mut linux_selection_drag = false;
    if comp_blocked || !s.composer.focused {
        s.composer_drag_scroll.clear_composer();
    } else {
        match down_known {
            Some(true) => {
                if !s.composer_drag_scroll.was_down
                    && let Some(p) = s.composer_drag_scroll.pointer
                    && point_in_composer_text(p, rect, zoom)
                {
                    s.composer_drag_scroll.composer_active = true;
                    s.composer_drag_scroll.composer_press_origin = Some(p);
                    s.composer_drag_scroll.composer_drag_confirmed = false;
                    s.composer_drag_scroll.focus_line_accum = 0.0;
                    s.composer_drag_scroll.composer_stall_ticks = 0;
                }
                if s.composer_drag_scroll.composer_active
                    && !s.composer_drag_scroll.composer_drag_confirmed
                    && let (Some(origin), Some(p)) = (
                        s.composer_drag_scroll.composer_press_origin,
                        s.composer_drag_scroll.pointer,
                    )
                    && drag_crossed_threshold(origin, p, rect, zoom)
                {
                    s.composer_drag_scroll.composer_drag_confirmed = true;
                }
            }
            Some(false) => {
                s.composer_drag_scroll.clear_composer();
            }
            None => {
                s.composer_drag_scroll.composer_active = false;
                s.composer_drag_scroll.composer_press_origin = None;
                s.composer_drag_scroll.composer_drag_confirmed = false;
                if raw_drag_sel_move {
                    let outside_vertical = s
                        .composer_drag_scroll
                        .pointer
                        .is_some_and(|[_, py]| py < rect[1] || py > rect[1] + rect[3]);
                    if outside_vertical {
                        linux_selection_drag = true;
                        s.composer_drag_scroll.linux_rim_moves = 2;
                    } else if s
                        .composer_drag_scroll
                        .pointer
                        .is_some_and(|p| point_in_composer_text(p, rect, zoom))
                    {
                        s.composer_drag_scroll.linux_rim_moves =
                            s.composer_drag_scroll.linux_rim_moves.saturating_add(1);
                        // Require >= 2 consecutive pointer-driven focus moves inside the rim so a
                        // single Shift+click in the top/bottom 10pt never misfires auto-scroll.
                        linux_selection_drag = s.composer_drag_scroll.linux_rim_moves >= 2;
                    }
                } else if fresh_move {
                    s.composer_drag_scroll.linux_rim_moves = 0;
                }
            }
        }
    }
    s.composer_drag_scroll.was_down = down;
    s.composer_drag_scroll.last_selection = Some(current_sel);

    if chat_blocked || down_known == Some(false) {
        s.composer_drag_scroll.clear_chat();
    }

    let move_dt = s
        .composer_drag_scroll
        .last_move_tick
        .map_or(INITIAL_STEP_SECONDS, |prev| {
            ((time - prev) as f32).clamp(INITIAL_STEP_SECONDS, MAX_STEP_SECONDS)
        });
    if fresh_move {
        s.composer_drag_scroll.last_move_tick = Some(time);
    }

    let mut view_dirty = false;
    let mut keep_waking = false;
    let mut composer_stepped = false;
    let mut chat_stepped = false;

    if let Some([px, py]) = s.composer_drag_scroll.pointer {
        // 1. Composer drag-selection vertical auto-scroll.
        let composer_held = s.composer_drag_scroll.composer_active
            && s.composer_drag_scroll.composer_drag_confirmed
            && down;
        let scroll = s.composer_drag_scroll.composer_scroll.get();
        let [line_height, font_size, _, _] = s.composer_drag_scroll.composer_metrics.get();
        let line_h = line_height.max(12.0);
        let font_sz = font_size.max(10.0);

        if (composer_held || linux_selection_drag)
            && let Some(step) = edge_scroll_step(
                py,
                rect,
                scroll,
                zoom,
                COMPOSER_EDGE_INSET,
                COMPOSER_MIN_SPEED,
                COMPOSER_EDGE_SPEED,
                COMPOSER_OUTSIDE_GAIN,
                COMPOSER_MAX_SPEED,
            )
        {
            let dir_i = if step.dir > 0.0 { 1 } else { -1 };
            if s.composer_drag_scroll.last_scroll_dir != dir_i {
                s.composer_drag_scroll.focus_line_accum = 0.0;
                s.composer_drag_scroll.last_composer_offset = scroll[0];
                s.composer_drag_scroll.last_scroll_dir = dir_i;
                s.composer_drag_scroll.composer_stall_ticks = 0;
            }

            let stalled = composer_held
                && record_stall_tick(
                    &mut s.composer_drag_scroll.composer_stall_ticks,
                    &mut s.composer_drag_scroll.composer_stall_offset,
                    scroll[0],
                );
            if stalled {
                if s.composer_drag_scroll.composer_gliding {
                    tx.scroll_to_instant(COMPOSER_SCROLL_KEY, 0.0, scroll[0]);
                    s.composer_drag_scroll.composer_gliding = false;
                    s.composer_drag_scroll.composer_held_glide = false;
                    s.composer_drag_scroll.composer_glide_started = None;
                }
                s.composer_drag_scroll.clear_composer();
            } else {
                composer_stepped = true;
                let lookahead = if composer_held {
                    step.speed * GLIDE_LOOKAHEAD_SECONDS
                } else {
                    (step.speed * (GLIDE_LOOKAHEAD_SECONDS + move_dt)).min(line_h * 4.0)
                };
                let target_y = (scroll[0] + step.dir * lookahead).clamp(0.0, scroll[1]);
                if (target_y - scroll[0]).abs() > 0.5 {
                    tx.scroll_to_with(COMPOSER_SCROLL_KEY, 0.0, target_y, DRAG_SCROLL_SPRING);
                    s.composer_drag_scroll.composer_gliding = true;
                    s.composer_drag_scroll.composer_held_glide = composer_held;
                    s.composer_drag_scroll.composer_glide_started = Some(time);
                }

                // When the mouse button is held stationary outside the edge, Rune's `input_drag`
                // does not fire again until the mouse moves; track actual scrolled distance and
                // advance `s.composer.focus` in lockstep (paced to avoid per-frame view commits).
                if composer_held && !fresh_move {
                    let scrolled_delta =
                        (scroll[0] - s.composer_drag_scroll.last_composer_offset) * step.dir;
                    s.composer_drag_scroll.last_composer_offset = scroll[0];
                    if scrolled_delta > 0.0 {
                        s.composer_drag_scroll.focus_line_accum += scrolled_delta / line_h;
                    }
                    let reached_end =
                        (step.dir > 0.0 && scroll[0] >= scroll[1] - 1.0 && step.outside)
                            || (step.dir < 0.0 && scroll[0] <= 1.0 && step.outside);
                    let commit_ready = s
                        .composer_drag_scroll
                        .last_focus_commit
                        .is_none_or(|prev| time - prev >= FOCUS_COMMIT_INTERVAL);
                    let content_w = (rect[2] / step.scale).max(font_sz * 4.0);
                    let x_frac = if rect[2] > 1.0 {
                        ((px - rect[0]) / rect[2]).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let mut target_focus = None;
                    if reached_end {
                        let boundary = if step.dir > 0.0 {
                            s.composer.text.len()
                        } else {
                            0
                        };
                        if s.composer.focus != boundary {
                            target_focus = Some(boundary);
                        }
                        s.composer_drag_scroll.focus_line_accum = 0.0;
                    } else if commit_ready && s.composer_drag_scroll.focus_line_accum >= 1.0 {
                        let lines = s.composer_drag_scroll.focus_line_accum.floor() as usize;
                        s.composer_drag_scroll.focus_line_accum -= lines as f32;
                        let next_focus = advance_focus_by_lines(
                            &s.composer.text,
                            s.composer.focus,
                            dir_i,
                            lines,
                            x_frac,
                            content_w,
                            font_sz,
                        );
                        if next_focus != s.composer.focus {
                            target_focus = Some(next_focus);
                        }
                    }
                    if let Some(next_focus) = target_focus {
                        let anchor = s.composer.anchor;
                        s.composer.set_selection(anchor, next_focus);
                        s.composer_drag_scroll.last_selection =
                            Some((s.composer.text.len(), s.composer.anchor, s.composer.focus));
                        s.composer_drag_scroll.last_focus_commit = Some(time);
                        view_dirty = true;
                    }
                } else {
                    s.composer_drag_scroll.last_composer_offset = scroll[0];
                    s.composer_drag_scroll.focus_line_accum = 0.0;
                }

                let more_room = (step.dir > 0.0 && scroll[0] < scroll[1] - 0.5)
                    || (step.dir < 0.0 && scroll[0] > 0.5);
                if composer_held && more_room {
                    keep_waking = true;
                }
            }
        } else {
            s.composer_drag_scroll.composer_stall_ticks = 0;
        }

        // Stop residual held-button composer glide immediately once pointer leaves the edge or
        // releases, and flush any pending line focus accrued during the final frames of a hold.
        // For pointer-move-only steps (platforms without OS button polling), expire the glide
        // cleanly once settled so later re-entry never cancels wheel scroll momentum.
        let pointer_back_inside = point_in_rect([px, py], rect)
            && edge_scroll_step(
                py,
                rect,
                scroll,
                zoom,
                COMPOSER_EDGE_INSET,
                COMPOSER_MIN_SPEED,
                COMPOSER_EDGE_SPEED,
                COMPOSER_OUTSIDE_GAIN,
                COMPOSER_MAX_SPEED,
            )
            .is_none();
        if !composer_stepped && s.composer_drag_scroll.composer_gliding {
            let linux_settled = !s.composer_drag_scroll.composer_held_glide
                && s.composer_drag_scroll
                    .composer_glide_started
                    .is_none_or(|t0| time - t0 >= LINUX_GLIDE_SETTLE_SECONDS);
            if linux_settled {
                s.composer_drag_scroll.composer_gliding = false;
                s.composer_drag_scroll.composer_glide_started = None;
            } else if s.composer_drag_scroll.composer_held_glide
                || pointer_back_inside
                || comp_blocked
            {
                tx.scroll_to_instant(COMPOSER_SCROLL_KEY, 0.0, scroll[0]);
                s.composer_drag_scroll.composer_gliding = false;
                s.composer_drag_scroll.composer_held_glide = false;
                s.composer_drag_scroll.composer_glide_started = None;
                if s.composer_drag_scroll.last_scroll_dir != 0 {
                    let dir_i = s.composer_drag_scroll.last_scroll_dir;
                    let reached_bottom =
                        dir_i > 0 && scroll[0] >= scroll[1] - 1.0 && py > rect[1] + rect[3];
                    let reached_top = dir_i < 0 && scroll[0] <= 1.0 && py < rect[1];
                    let boundary = if reached_bottom {
                        Some(s.composer.text.len())
                    } else if reached_top {
                        Some(0)
                    } else {
                        let lines = s.composer_drag_scroll.focus_line_accum.floor() as usize;
                        if lines > 0 && !comp_blocked && s.composer.focused {
                            let content_w = (rect[2] / zoom).max(font_sz * 4.0);
                            let x_frac = if rect[2] > 1.0 {
                                ((px - rect[0]) / rect[2]).clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            Some(advance_focus_by_lines(
                                &s.composer.text,
                                s.composer.focus,
                                dir_i,
                                lines,
                                x_frac,
                                content_w,
                                font_sz,
                            ))
                        } else {
                            None
                        }
                    };
                    if let Some(next_focus) = boundary
                        && !comp_blocked
                        && s.composer.focused
                        && next_focus != s.composer.focus
                    {
                        let anchor = s.composer.anchor;
                        s.composer.set_selection(anchor, next_focus);
                        s.composer_drag_scroll.last_selection =
                            Some((s.composer.text.len(), s.composer.anchor, s.composer.focus));
                        view_dirty = true;
                    }
                    s.composer_drag_scroll.focus_line_accum = 0.0;
                    s.composer_drag_scroll.last_scroll_dir = 0;
                }
            }
        }

        // 2. Conversation timeline (`chat-scroll`) drag-selection auto-scroll.
        if s.composer_drag_scroll.chat_active {
            let chat_rect = s.composer_drag_scroll.chat_rect.get();
            let chat_scroll = s.composer_drag_scroll.chat_scroll.get();
            if let Some(step) = edge_scroll_step(
                py,
                chat_rect,
                chat_scroll,
                zoom,
                CHAT_EDGE_INSET,
                CHAT_MIN_SPEED,
                CHAT_EDGE_SPEED,
                CHAT_OUTSIDE_GAIN,
                CHAT_MAX_SPEED,
            ) {
                let stalled = record_stall_tick(
                    &mut s.composer_drag_scroll.chat_stall_ticks,
                    &mut s.composer_drag_scroll.chat_stall_offset,
                    chat_scroll[0],
                );
                if stalled {
                    s.composer_drag_scroll.clear_chat();
                } else {
                    chat_stepped = true;
                    let lookahead = step.speed * GLIDE_LOOKAHEAD_SECONDS;
                    let target_y =
                        (chat_scroll[0] + step.dir * lookahead).clamp(0.0, chat_scroll[1]);
                    if (target_y - chat_scroll[0]).abs() > 0.5 {
                        tx.scroll_to_with(CHAT_SCROLL_KEY, 0.0, target_y, DRAG_SCROLL_SPRING);
                        s.composer_drag_scroll.chat_gliding = true;
                    }
                    let more_room = (step.dir > 0.0 && chat_scroll[0] < chat_scroll[1] - 0.5)
                        || (step.dir < 0.0 && chat_scroll[0] > 0.5);
                    if more_room {
                        keep_waking = true;
                    }
                }
            } else {
                s.composer_drag_scroll.chat_stall_ticks = 0;
            }
        }
    }

    if !chat_stepped && s.composer_drag_scroll.chat_gliding {
        let offset_y = s.composer_drag_scroll.chat_scroll.get()[0];
        tx.scroll_to_instant(CHAT_SCROLL_KEY, 0.0, offset_y);
        s.composer_drag_scroll.chat_gliding = false;
    }

    if keep_waking {
        s.composer_drag_scroll.last_tick = Some(time);
        tx.wake_after(Duration::ZERO);
    } else {
        s.composer_drag_scroll.last_tick = None;
        s.composer_drag_scroll.last_focus_commit = None;
    }

    view_dirty
}

/// Returns `true` when an active auto-scroll has produced no measurable offset delta for more than
/// [`MAX_STALL_TICKS`] consecutive ticks (e.g. unmounted or clamped viewport).
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn record_stall_tick(stall_ticks: &mut u8, stall_offset: &mut f32, current_offset: f32) -> bool {
    if *stall_ticks == 0 {
        *stall_offset = current_offset;
        *stall_ticks = 1;
        return false;
    }
    if (current_offset - *stall_offset).abs() < 0.25 {
        *stall_ticks = stall_ticks.saturating_add(1);
    } else {
        *stall_offset = current_offset;
        *stall_ticks = 1;
    }
    *stall_ticks > MAX_STALL_TICKS
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
#[derive(Clone, Copy, Debug)]
struct EdgeStep {
    /// `+1.0` to scroll down, `-1.0` to scroll up.
    dir: f32,
    /// Scroll speed in layout points per second.
    speed: f32,
    /// Window-points-per-layout-point scale factor.
    scale: f32,
    /// True when the pointer is strictly outside the viewport's top or bottom edge.
    outside: bool,
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn point_in_rect(point: [f32; 2], rect: [f32; 4]) -> bool {
    rect[2] > 0.0
        && rect[3] > 0.0
        && point[0] >= rect[0]
        && point[0] <= rect[0] + rect[2]
        && point[1] >= rect[1]
        && point[1] <= rect[1] + rect[3]
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn point_in_composer_text(point: [f32; 2], rect: [f32; 4], zoom: f32) -> bool {
    let gutter = (SCROLLBAR_GUTTER * zoom.max(0.5)).min(rect[2] * 0.25);
    let text_w = (rect[2] - gutter).max(0.0);
    text_w > 0.0
        && rect[3] > 0.0
        && point[0] >= rect[0]
        && point[0] <= rect[0] + text_w
        && point[1] >= rect[1]
        && point[1] <= rect[1] + rect[3]
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn drag_crossed_threshold(origin: [f32; 2], point: [f32; 2], rect: [f32; 4], zoom: f32) -> bool {
    if point[1] < rect[1] || point[1] > rect[1] + rect[3] {
        return true;
    }
    let dx = point[0] - origin[0];
    let dy = point[1] - origin[1];
    let min_dist = DRAG_THRESHOLD * zoom.max(0.5);
    dx * dx + dy * dy >= min_dist * min_dist
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
#[allow(clippy::too_many_arguments)]
fn edge_scroll_step(
    py: f32,
    rect: [f32; 4],
    scroll: [f32; 4],
    zoom: f32,
    edge_inset: f32,
    min_speed: f32,
    edge_speed: f32,
    outside_gain: f32,
    max_speed: f32,
) -> Option<EdgeStep> {
    let [_, top, w, h] = rect;
    let [offset_y, max_y, viewport_h, _] = scroll;
    if w <= 0.0 || h <= 0.0 || max_y <= 0.5 {
        return None;
    }
    let scale = if viewport_h > 1.0 {
        (h / viewport_h).clamp(0.5, 4.0)
    } else {
        zoom.max(0.5)
    };
    let layout_h = h / scale;
    let inset = edge_inset.min(layout_h * 0.25).max(2.0);
    let inset_px = inset * scale;
    let bottom = top + h;

    let (dir, past_px, outside) = if py > bottom - inset_px && offset_y < max_y - 0.5 {
        (1.0, py - (bottom - inset_px), py > bottom)
    } else if py < top + inset_px && offset_y > 0.5 {
        (-1.0, (top + inset_px) - py, py < top)
    } else {
        return None;
    };

    let past_layout = (past_px / scale).max(0.0);
    let speed = if past_layout <= inset {
        let ratio = (past_layout / inset).clamp(0.0, 1.0);
        min_speed + ratio * (edge_speed - min_speed)
    } else {
        let outside_dist = past_layout - inset;
        (edge_speed + outside_dist * outside_gain).min(max_speed)
    };

    Some(EdgeStep {
        dir,
        speed,
        scale,
        outside,
    })
}

/// Advances a byte offset `focus` vertically by `steps` visual lines (`dir > 0` down, `dir < 0` up),
/// handling both `\n`-delimited paragraphs and soft-wrapped long paragraphs while preserving UTF-8
/// character boundaries.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub(crate) fn advance_focus_by_lines(
    text: &str,
    focus: usize,
    dir: i32,
    steps: usize,
    x_frac: f32,
    content_width: f32,
    font_size: f32,
) -> usize {
    if text.is_empty() || steps == 0 || dir == 0 {
        return text.floor_char_boundary(focus.min(text.len()));
    }
    let focus = text.floor_char_boundary(focus.min(text.len()));
    let width = content_width.max(font_size * 4.0);
    let x_frac = x_frac.clamp(0.0, 1.0);

    let (mut p_start, mut p_end) = paragraph_bounds(text, focus);
    let mut lines = wrap_paragraph(&text[p_start..p_end], width, font_size);
    let local_focus = focus - p_start;
    let mut line_idx = visual_line_of(&lines, local_focus);
    let mut remaining = steps;

    if dir > 0 {
        while remaining > 0 {
            let below = lines.len().saturating_sub(1 + line_idx);
            if remaining <= below {
                line_idx += remaining;
                return p_start
                    + byte_at_fraction(
                        &text[p_start..p_end],
                        &lines[line_idx],
                        x_frac,
                        width,
                        font_size,
                    );
            }
            remaining -= below + 1;
            if p_end >= text.len() {
                return text.len();
            }
            p_start = p_end + 1;
            p_end = next_newline(text, p_start);
            lines = wrap_paragraph(&text[p_start..p_end], width, font_size);
            line_idx = 0;
        }
        p_start
            + byte_at_fraction(
                &text[p_start..p_end],
                &lines[line_idx],
                x_frac,
                width,
                font_size,
            )
    } else {
        while remaining > 0 {
            if remaining <= line_idx {
                line_idx -= remaining;
                return p_start
                    + byte_at_fraction(
                        &text[p_start..p_end],
                        &lines[line_idx],
                        x_frac,
                        width,
                        font_size,
                    );
            }
            remaining -= line_idx + 1;
            if p_start == 0 {
                return 0;
            }
            p_end = p_start - 1;
            p_start = prev_newline(text, p_end);
            lines = wrap_paragraph(&text[p_start..p_end], width, font_size);
            line_idx = lines.len().saturating_sub(1);
        }
        p_start
            + byte_at_fraction(
                &text[p_start..p_end],
                &lines[line_idx],
                x_frac,
                width,
                font_size,
            )
    }
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn paragraph_bounds(text: &str, byte: usize) -> (usize, usize) {
    let start = prev_newline(text, byte);
    let end = next_newline(text, byte);
    (start, end)
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn prev_newline(text: &str, byte: usize) -> usize {
    text.as_bytes()[..byte]
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |i| i + 1)
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn next_newline(text: &str, byte: usize) -> usize {
    text.as_bytes()[byte..]
        .iter()
        .position(|&b| b == b'\n')
        .map_or(text.len(), |i| byte + i)
}

/// Splits a single `\n`-free paragraph into approximate visual lines matching `content_width`.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn wrap_paragraph(para: &str, content_width: f32, font_size: f32) -> Vec<Range<usize>> {
    let mut lines = Vec::new();
    let mut line_start = 0usize;
    let mut line_w = 0.0f32;
    let mut last_break: Option<(usize, f32)> = None;

    for (idx, ch) in para.char_indices() {
        let cw = approx_char_width(ch, font_size);
        let ch_end = idx + ch.len_utf8();
        if line_w + cw > content_width && idx > line_start {
            if let Some((break_end, after_w)) = last_break.filter(|(b, _)| *b > line_start) {
                lines.push(line_start..break_end);
                line_start = break_end;
                line_w = after_w + cw;
                last_break = None;
            } else {
                lines.push(line_start..idx);
                line_start = idx;
                line_w = cw;
                last_break = None;
            }
        } else {
            line_w += cw;
            if let Some((_, ref mut after_w)) = last_break {
                *after_w += cw;
            }
        }
        if ch.is_ascii_whitespace() {
            last_break = Some((ch_end, 0.0));
        }
    }
    lines.push(line_start..para.len());
    lines
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn visual_line_of(lines: &[Range<usize>], local_byte: usize) -> usize {
    for (i, range) in lines.iter().enumerate() {
        if local_byte < range.end || i + 1 == lines.len() {
            return i;
        }
    }
    lines.len().saturating_sub(1)
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn byte_at_fraction(
    para: &str,
    range: &Range<usize>,
    x_frac: f32,
    content_width: f32,
    font_size: f32,
) -> usize {
    let slice = &para[range.clone()];
    if slice.is_empty() || x_frac <= 0.0 {
        return range.start;
    }
    let target_w = x_frac * content_width;
    let mut acc = 0.0f32;
    for (idx, ch) in slice.char_indices() {
        let cw = approx_char_width(ch, font_size);
        if acc + cw * 0.5 >= target_w {
            return range.start + idx;
        }
        acc += cw;
    }
    range.end
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn approx_char_width(ch: char, font_size: f32) -> f32 {
    let code = ch as u32;
    if ch == '\t' {
        return font_size * 2.2;
    }
    // Zero-width combining marks, joiners and variation selectors.
    if matches!(
        code,
        0x0300..=0x036F | 0x200B..=0x200D | 0xFE00..=0xFE0F | 0xE0100..=0xE01EF
    ) {
        return 0.0;
    }
    // CJK, Kana, Hangul, fullwidth forms, and common emoji blocks.
    if matches!(
        code,
        0x1100..=0x115F
            | 0x2E80..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE6F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F300..=0x1FAFF
            | 0x20000..=0x3FFFD
    ) {
        return font_size;
    }
    font_size * 0.56
}

#[cfg(all(test, not(any(target_os = "ios", target_os = "android"))))]
mod tests {
    use super::*;
    use crate::{fixtures, model::State, view};
    use rune::{Env, Runtime};

    struct ResetGuard;
    impl Drop for ResetGuard {
        fn drop(&mut self) {
            crate::desktop::set_primary_pointer_down_for_test(None);
        }
    }

    fn long_multiline_text(lines: usize) -> String {
        (1..=lines)
            .map(|i| format!("第{i:02}行：这是一段用于测试对话框长文本鼠标拖选滚动的示例内容"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn chat_runtime_with_long_composer(text: &str) -> Runtime<State> {
        let mut s = State::default();
        fixtures::chat(&mut s);
        s.composer.replace_text(text);
        s.composer.set_caret(0);
        s.composer.focused = true;
        s.composer_edited();

        let mut rt = Runtime::new(s, view::view, (1280.0, 860.0), Env::default());
        rt.poll = Some(view::poll_motion);
        // Settle initial layout and ensure `composer-input/scroll` reports its drawn rect & scroll max.
        rt.frame(0.0);
        rt.frame(0.016);
        rt.frame(0.016);
        rt
    }

    #[test]
    fn advance_focus_steps_down_and_up_across_multiline_and_cjk() {
        let text = long_multiline_text(20);
        let f0 = 0;
        let f1 = advance_focus_by_lines(&text, f0, 1, 3, 0.2, 600.0, 15.0);
        assert!(text.is_char_boundary(f1));
        assert_eq!(text[..f1].matches('\n').count(), 3);

        let f2 = advance_focus_by_lines(&text, f1, -1, 2, 0.2, 600.0, 15.0);
        assert!(text.is_char_boundary(f2));
        assert_eq!(text[..f2].matches('\n').count(), 1);

        let end = advance_focus_by_lines(&text, f2, 1, 100, 0.5, 600.0, 15.0);
        assert_eq!(end, text.len());

        let start = advance_focus_by_lines(&text, end, -1, 100, 0.5, 600.0, 15.0);
        assert_eq!(start, 0);
    }

    #[test]
    fn advance_focus_steps_through_single_soft_wrapped_paragraph() {
        let text = "长文本连续软换行测试内容".repeat(40);
        let f1 = advance_focus_by_lines(&text, 0, 1, 2, 0.0, 240.0, 15.0);
        assert!(f1 > 0 && f1 < text.len());
        assert!(text.is_char_boundary(f1));

        let f2 = advance_focus_by_lines(&text, f1, 1, 2, 0.0, 240.0, 15.0);
        assert!(f2 > f1 && f2 < text.len());
        assert!(text.is_char_boundary(f2));

        let back = advance_focus_by_lines(&text, f2, -1, 2, 0.0, 240.0, 15.0);
        assert!(back < f2);
        assert!(text.is_char_boundary(back));
    }

    #[test]
    fn composer_drag_selection_scrolls_down_and_up_on_pointer_moves() {
        let _guard = ResetGuard;
        crate::desktop::set_primary_pointer_down_for_test(None);
        let text = long_multiline_text(40);
        let mut rt = chat_runtime_with_long_composer(&text);

        let rect = rt.state.composer_drag_scroll.composer_rect.get();
        let initial_scroll = rt.state.composer_drag_scroll.composer_scroll.get();
        assert!(rect[2] > 100.0 && rect[3] > 40.0, "composer rect: {rect:?}");
        assert!(
            initial_scroll[1] > 100.0,
            "long text must overflow composer viewport: {initial_scroll:?}"
        );

        let x = rect[0] + 40.0;
        let start_y = rect[1] + 16.0;
        let below_y = rect[1] + rect[3] + 24.0;

        rt.pointer_move(x, start_y);
        rt.frame(0.016);
        rt.pointer_down(x, start_y);
        rt.frame(0.016);

        let anchor_after_down = rt.state.composer.anchor;
        assert!(anchor_after_down < text.len() / 4);

        // Drag downward past the bottom edge across several moves -> viewport must scroll down
        // and extend selection focus into lines that started below the fold.
        let mut max_offset_seen = 0.0f32;
        for step in 0..12 {
            rt.pointer_move(x + (step % 3) as f32 * 2.0, below_y + step as f32 * 0.5);
            rt.frame(0.016);
            max_offset_seen =
                max_offset_seen.max(rt.state.composer_drag_scroll.composer_scroll.get()[0]);
        }
        let focus_after_down_drag = rt.state.composer.focus;
        assert!(
            max_offset_seen > 80.0,
            "expected composer to scroll downward while drag-selecting, got offset={max_offset_seen}"
        );
        assert!(
            focus_after_down_drag > anchor_after_down + 200,
            "expected selection focus to extend into scrolled-in lines: anchor={anchor_after_down}, focus={focus_after_down_drag}"
        );

        // Now drag upward past the top edge -> viewport must scroll back upward.
        let above_y = (rect[1] - 24.0).max(4.0);
        let offset_before_up = rt.state.composer_drag_scroll.composer_scroll.get()[0];
        for step in 0..12 {
            rt.pointer_move(x + (step % 3) as f32 * 2.0, above_y - step as f32 * 0.2);
            rt.frame(0.016);
        }
        let offset_after_up = rt.state.composer_drag_scroll.composer_scroll.get()[0];
        assert!(
            offset_after_up < offset_before_up - 40.0,
            "expected composer to scroll upward when dragging past top edge: before={offset_before_up}, after={offset_after_up}"
        );

        // Release pointer and let any final bounded glide settle; further pointer moves outside
        // the viewport must NOT scroll and `composer_gliding` must expire cleanly.
        rt.pointer_up(x, above_y);
        for _ in 0..30 {
            rt.frame(0.016);
        }
        assert!(
            !rt.state.composer_drag_scroll.composer_gliding,
            "Linux bounded glide must settle and clear composer_gliding"
        );
        let offset_after_release = rt.state.composer_drag_scroll.composer_scroll.get()[0];
        for step in 0..5 {
            rt.pointer_move(x, below_y + step as f32);
            rt.frame(0.016);
        }
        assert!(
            (rt.state.composer_drag_scroll.composer_scroll.get()[0] - offset_after_release).abs()
                < 0.5,
            "pointer moves after release must not auto-scroll composer"
        );
    }

    #[test]
    fn composer_drag_selection_auto_scrolls_while_held_stationary_outside_edge_and_stops_on_release()
     {
        let _guard = ResetGuard;
        crate::desktop::set_primary_pointer_down_for_test(Some(false));
        let text = long_multiline_text(50);
        let mut rt = chat_runtime_with_long_composer(&text);

        let rect = rt.state.composer_drag_scroll.composer_rect.get();
        let max_scroll = rt.state.composer_drag_scroll.composer_scroll.get()[1];
        assert!(max_scroll > 150.0);

        let x = rect[0] + 50.0;
        let start_y = rect[1] + 16.0;
        let below_y = rect[1] + rect[3] + 30.0;

        rt.pointer_move(x, start_y);
        rt.frame(0.016);
        crate::desktop::set_primary_pointer_down_for_test(Some(true));
        rt.pointer_down(x, start_y);
        rt.frame(0.016);

        // Move ONCE past the bottom edge, then hold the pointer completely stationary.
        rt.pointer_move(x, below_y);
        rt.frame(0.016);
        let offset_after_first_move = rt.state.composer_drag_scroll.composer_scroll.get()[0];
        let focus_after_first_move = rt.state.composer.focus;

        for _ in 0..40 {
            rt.frame(0.016);
        }
        let offset_after_hold = rt.state.composer_drag_scroll.composer_scroll.get()[0];
        let focus_after_hold = rt.state.composer.focus;
        assert!(
            offset_after_hold > offset_after_first_move + 100.0,
            "holding pointer stationary below edge must keep scrolling: first={offset_after_first_move}, hold={offset_after_hold}"
        );
        assert!(
            focus_after_hold > focus_after_first_move,
            "holding pointer stationary below edge must keep extending selection focus: first={focus_after_first_move}, hold={focus_after_hold}"
        );

        // Release mouse button: scrolling must stop immediately even while pointer stays below edge.
        crate::desktop::set_primary_pointer_down_for_test(Some(false));
        rt.pointer_up(x, below_y);
        rt.frame(0.016);
        let offset_at_release = rt.state.composer_drag_scroll.composer_scroll.get()[0];
        for _ in 0..10 {
            rt.frame(0.016);
        }
        assert!(
            (rt.state.composer_drag_scroll.composer_scroll.get()[0] - offset_at_release).abs()
                < 0.5,
            "auto-scroll must stop immediately on button release"
        );
        assert!(!rt.state.composer_drag_scroll.composer_active);
    }

    #[test]
    fn composer_drag_selection_from_bottom_scrolls_all_the_way_to_top_when_held_above() {
        let _guard = ResetGuard;
        crate::desktop::set_primary_pointer_down_for_test(Some(false));
        let text = long_multiline_text(45);
        let mut rt = chat_runtime_with_long_composer(&text);

        let max_scroll = rt.state.composer_drag_scroll.composer_scroll.get()[1];
        assert!(max_scroll > 150.0);
        // Start scrolled to the bottom.
        rt.update(|_, tx| tx.scroll_to_instant(COMPOSER_SCROLL_KEY, 0.0, max_scroll));
        rt.frame(0.016);
        let scrolled_start = rt.state.composer_drag_scroll.composer_scroll.get()[0];
        assert!(scrolled_start > 100.0);

        let rect = rt.state.composer_drag_scroll.composer_rect.get();
        let x = rect[0] + 50.0;
        let start_y = rect[1] + rect[3] - 18.0;
        let above_y = (rect[1] - 40.0).max(4.0);

        rt.pointer_move(x, start_y);
        rt.frame(0.016);
        crate::desktop::set_primary_pointer_down_for_test(Some(true));
        rt.pointer_down(x, start_y);
        rt.frame(0.016);
        let anchor = rt.state.composer.anchor;
        assert!(anchor > text.len() / 2);

        rt.pointer_move(x, above_y);
        rt.frame(0.016);
        for _ in 0..180 {
            rt.frame(0.016);
        }

        let final_offset = rt.state.composer_drag_scroll.composer_scroll.get()[0];
        assert!(
            final_offset <= 1.0,
            "holding pointer above top edge must scroll back to top, got {final_offset}"
        );
        assert!(
            !rt.state.composer.text[..rt.state.composer.focus].contains('\n'),
            "reaching top while held above edge must extend selection focus onto line 0, got focus={}",
            rt.state.composer.focus
        );
        assert_eq!(rt.state.composer.anchor, anchor);
    }

    #[test]
    fn chat_scroll_auto_scrolls_while_dragging_selectable_messages() {
        let _guard = ResetGuard;
        crate::desktop::set_primary_pointer_down_for_test(Some(false));
        let mut s = State::default();
        fixtures::long_chat(&mut s);
        let mut rt = Runtime::new(s, view::view, (1280.0, 860.0), Env::default());
        rt.poll = Some(view::poll_motion);
        rt.frame(0.0);
        rt.frame(0.016);
        rt.frame(0.016);

        let chat_rect = rt.state.composer_drag_scroll.chat_rect.get();
        let initial_scroll = rt.state.composer_drag_scroll.chat_scroll.get();
        assert!(chat_rect[2] > 200.0 && chat_rect[3] > 200.0);
        assert!(
            initial_scroll[1] > 200.0,
            "long_chat must overflow chat-scroll: {initial_scroll:?}"
        );

        // Locate an actual visible selectable message text element inside `chat-scroll` so the
        // test exercises Rune's real `on_selection_change` -> `selection_change(...)` path.
        let msg_el = rt
            .elements()
            .into_iter()
            .rev()
            .find(|e| {
                e.text.as_deref().is_some_and(|t| t.len() >= 12)
                    && e.rect[2] > 40.0
                    && e.rect[3] >= 12.0
                    && e.rect[1] >= chat_rect[1] + 40.0
                    && e.rect[1] + e.rect[3] <= chat_rect[1] + chat_rect[3] - 20.0
                    && e.rect[0] >= chat_rect[0]
                    && e.rect[0] + e.rect[2] <= chat_rect[0] + chat_rect[2]
            })
            .expect("visible message text inside chat-scroll");
        let start_x = msg_el.rect[0] + (msg_el.rect[2] * 0.5).min(60.0);
        let start_y = msg_el.rect[1] + msg_el.rect[3] * 0.5;
        let above_y = (chat_rect[1] - 20.0).max(2.0);

        rt.pointer_move(start_x, start_y);
        rt.frame(0.016);
        crate::desktop::set_primary_pointer_down_for_test(Some(true));
        rt.pointer_down(start_x, start_y);
        rt.frame(0.016);
        rt.pointer_move((start_x - 36.0).max(chat_rect[0] + 4.0), start_y);
        rt.frame(0.016);
        assert!(
            rt.state.composer_drag_scroll.chat_active,
            "dragging over selectable message text must activate chat_active via selection_change"
        );

        let before = rt.state.composer_drag_scroll.chat_scroll.get()[0];
        rt.pointer_move(start_x, above_y);
        for _ in 0..25 {
            rt.frame(0.016);
        }
        let after = rt.state.composer_drag_scroll.chat_scroll.get()[0];
        assert!(
            after < before - 50.0,
            "chat-scroll must scroll upward during active message drag-selection: before={before}, after={after}"
        );

        // Release pointer outside window -> must stop both our poll and Rune's native edge-scroll.
        crate::desktop::set_primary_pointer_down_for_test(Some(false));
        rt.pointer_up(start_x, above_y);
        rt.frame(0.016);
        assert!(
            !rt.state.composer_drag_scroll.chat_active,
            "hardware button release must immediately clear chat_active"
        );
        let stopped = rt.state.composer_drag_scroll.chat_scroll.get()[0];
        for _ in 0..10 {
            rt.frame(0.016);
        }
        assert!(
            (rt.state.composer_drag_scroll.chat_scroll.get()[0] - stopped).abs() < 0.5,
            "chat-scroll must stop immediately once drag selection ends"
        );
    }

    #[test]
    fn clicks_and_scrollbar_drag_in_composer_rim_do_not_scroll_or_mutate_selection() {
        let _guard = ResetGuard;
        crate::desktop::set_primary_pointer_down_for_test(Some(false));
        let text = long_multiline_text(40);
        let mut rt = chat_runtime_with_long_composer(&text);

        let rect = rt.state.composer_drag_scroll.composer_rect.get();
        let x = rect[0] + 40.0;
        let bottom_rim_y = rect[1] + rect[3] - 4.0;

        // 1. Plain click & hold (200ms) inside bottom 10pt rim without dragging: must not scroll
        //    or turn the click into a multi-line selection.
        rt.pointer_move(x, bottom_rim_y);
        rt.frame(0.016);
        crate::desktop::set_primary_pointer_down_for_test(Some(true));
        rt.pointer_down(x, bottom_rim_y);
        rt.frame(0.016);
        let sel_after_down = (rt.state.composer.anchor, rt.state.composer.focus);
        let scroll_after_down = rt.state.composer_drag_scroll.composer_scroll.get()[0];
        for _ in 0..15 {
            rt.frame(0.016);
        }
        assert!(
            (rt.state.composer_drag_scroll.composer_scroll.get()[0] - scroll_after_down).abs()
                < 0.5,
            "holding a plain click in the 10pt rim must not scroll composer"
        );
        assert_eq!(
            (rt.state.composer.anchor, rt.state.composer.focus),
            sel_after_down,
            "holding a plain click in the 10pt rim must not mutate selection"
        );

        // 2. Double-click in the rim (release + second press) must not scroll.
        crate::desktop::set_primary_pointer_down_for_test(Some(false));
        rt.pointer_up(x, bottom_rim_y);
        rt.frame(0.016);
        crate::desktop::set_primary_pointer_down_for_test(Some(true));
        rt.pointer_down(x, bottom_rim_y);
        rt.frame(0.016);
        for _ in 0..6 {
            rt.frame(0.016);
        }
        assert!(
            (rt.state.composer_drag_scroll.composer_scroll.get()[0] - scroll_after_down).abs()
                < 0.5,
            "double-click in the 10pt rim must not scroll composer"
        );

        // 3. Shift+click in the rim must not scroll or mutate selection on hold.
        crate::desktop::set_primary_pointer_down_for_test(Some(false));
        rt.pointer_up(x, bottom_rim_y);
        rt.frame(0.016);
        rt.state.composer.set_caret(0);
        rt.frame(0.016);
        rt.pointer_move(x + 20.0, bottom_rim_y);
        rt.frame(0.016);
        crate::desktop::set_primary_pointer_down_for_test(Some(true));
        rt.pointer_down(x + 20.0, bottom_rim_y);
        rt.frame(0.016);
        let shift_focus = rt.state.composer.focus;
        rt.state.composer.set_selection(0, shift_focus);
        for _ in 0..15 {
            rt.frame(0.016);
        }
        assert!(
            (rt.state.composer_drag_scroll.composer_scroll.get()[0] - scroll_after_down).abs()
                < 0.5,
            "Shift+click in the 10pt rim must not trigger drag-scroll"
        );
        assert_eq!(rt.state.composer.focus, shift_focus);

        // 4. Press in the right-hand scrollbar gutter + drag vertically must not activate composer
        //    text drag-scroll.
        crate::desktop::set_primary_pointer_down_for_test(Some(false));
        rt.pointer_up(x + 20.0, bottom_rim_y);
        rt.frame(0.016);
        let gutter_x = rect[0] + rect[2] - 4.0;
        rt.pointer_move(gutter_x, rect[1] + 20.0);
        rt.frame(0.016);
        crate::desktop::set_primary_pointer_down_for_test(Some(true));
        rt.pointer_down(gutter_x, rect[1] + 20.0);
        rt.frame(0.016);
        rt.pointer_move(gutter_x, rect[1] + rect[3] + 20.0);
        rt.frame(0.016);
        assert!(
            !rt.state.composer_drag_scroll.composer_active,
            "pressing in the scrollbar gutter must not activate composer text drag-scroll"
        );
    }

    #[test]
    fn outside_press_sweeping_into_composer_does_not_activate_drag_scroll() {
        let _guard = ResetGuard;
        crate::desktop::set_primary_pointer_down_for_test(Some(false));
        let text = long_multiline_text(40);
        let mut rt = chat_runtime_with_long_composer(&text);

        let rect = rt.state.composer_drag_scroll.composer_rect.get();
        let outside_x = rect[0] + 40.0;
        let outside_y = (rect[1] - 30.0).max(4.0);
        let inside_y = rect[1] + rect[3] - 4.0;

        // Move pointer OUTSIDE composer, press down, then sweep INSIDE before poll observes press.
        rt.pointer_move(outside_x, outside_y);
        rt.frame(0.016);
        crate::desktop::set_primary_pointer_down_for_test(Some(true));
        rt.pointer_move(outside_x, inside_y);
        rt.frame(0.016);
        assert!(
            !rt.state.composer_drag_scroll.composer_active,
            "a drag starting outside composer_rect and sweeping inside must not activate composer_active"
        );
    }

    #[test]
    fn escape_overlay_bot_switch_preedit_and_blur_cancel_composer_and_chat_drag_scroll() {
        let _guard = ResetGuard;
        crate::desktop::set_primary_pointer_down_for_test(Some(true));
        let text = long_multiline_text(40);
        let mut rt = chat_runtime_with_long_composer(&text);

        // Helper to arm both flags.
        let arm = |s: &mut State| {
            s.composer_drag_scroll.composer_active = true;
            s.composer_drag_scroll.composer_drag_confirmed = true;
            s.composer_drag_scroll.chat_active = true;
        };

        // 1. Escape / note_key_or_edit clears both composer_active and chat_active.
        arm(&mut rt.state);
        rt.state.composer_drag_scroll.note_key_or_edit();
        assert!(!rt.state.composer_drag_scroll.composer_active);
        assert!(!rt.state.composer_drag_scroll.chat_active);

        // 2. Blocking overlay (`release_notes`) clears both on poll.
        arm(&mut rt.state);
        rt.state.release_notes = Some(("v0.7.19".into(), Vec::new()));
        rt.frame(0.016);
        assert!(!rt.state.composer_drag_scroll.composer_active);
        assert!(!rt.state.composer_drag_scroll.chat_active);
        rt.state.release_notes = None;
        rt.frame(0.016);

        // 3. IME preedit cancels composer_active on poll.
        arm(&mut rt.state);
        rt.state
            .composer
            .ime(&rune::Ime::Preedit("nihao".into(), None, Vec::new()));
        rt.frame(0.016);
        assert!(!rt.state.composer_drag_scroll.composer_active);
        rt.state.composer.cancel_composition();
        rt.frame(0.016);

        // 4. Thread / bot switch (`select_thread`) clears both.
        arm(&mut rt.state);
        rt.state.select_thread(Some("other-thread".into()));
        assert!(!rt.state.composer_drag_scroll.composer_active);
        assert!(!rt.state.composer_drag_scroll.chat_active);

        // 5. Window blur / close (`reset`) clears both.
        arm(&mut rt.state);
        reset(&mut rt.state);
        assert!(!rt.state.composer_drag_scroll.composer_active);
        assert!(!rt.state.composer_drag_scroll.chat_active);
    }

    #[test]
    fn stalled_unmounted_viewport_self_terminates_without_waking_forever() {
        let _guard = ResetGuard;
        crate::desktop::set_primary_pointer_down_for_test(None);
        let mut s = State::default();
        fixtures::long_chat(&mut s);
        // Simulate a stale/unmounted `chat-scroll` rect & scroll where `offset_y < max_y` yet
        // nothing ever advances `chat_scroll[0]` across ticks.
        s.composer_drag_scroll
            .chat_rect
            .set([200.0, 100.0, 600.0, 500.0]);
        s.composer_drag_scroll
            .chat_scroll
            .set([300.0, 1000.0, 500.0, 1500.0]);
        s.composer_drag_scroll.pointer = Some([400.0, 80.0]);
        s.composer_drag_scroll.chat_active = true;

        let mut rt = Runtime::new(s, |_, _| rune::el(), (1280.0, 860.0), Env::default());
        rt.poll = Some(poll);

        for _ in 0..10 {
            rt.frame(0.016);
        }
        assert!(
            !rt.state.composer_drag_scroll.chat_active,
            "stalled chat auto-scroll must self-terminate after MAX_STALL_TICKS"
        );
        assert!(
            rt.state.composer_drag_scroll.last_tick.is_none(),
            "stalled chat auto-scroll must clear last_tick and stop waking"
        );
    }

    #[test]
    fn keyboard_selection_does_not_trigger_pointer_drag_scroll() {
        let _guard = ResetGuard;
        crate::desktop::set_primary_pointer_down_for_test(Some(false));
        let text = long_multiline_text(40);
        let mut rt = chat_runtime_with_long_composer(&text);

        let rect = rt.state.composer_drag_scroll.composer_rect.get();
        let x = rect[0] + 40.0;
        let below_y = rect[1] + rect[3] + 40.0;

        // Park pointer below composer without pressing.
        rt.pointer_move(x, below_y);
        rt.frame(0.016);

        // Keyboard Shift+Right selection should not engage pointer drag-scroll.
        rt.key(rune::KeyEvent {
            key: rune::Key::Right,
            mods: rune::Mods {
                shift: true,
                ..rune::Mods::default()
            },
        });
        rt.frame(0.016);
        for _ in 0..5 {
            rt.frame(0.016);
        }
        assert!(
            rt.state.composer_drag_scroll.composer_scroll.get()[0] < 1.0,
            "keyboard selection must not trigger drag-scroll"
        );
        assert!(!rt.state.composer_drag_scroll.composer_active);
    }
}
