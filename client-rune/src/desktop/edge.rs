//! The usage bar hugs the right screen edge and shows each CLI limit as a ring.
//! Only Flow on macOS uses system glass. Drag to move it, click to expand the
//! usage card, click outside to fold it back, or double-click to open Genmubot.
use crate::model::State;
use rune::{App, AppHandle, Cx, El, Shape, canvas, col, row, text};
use serde_json::Value;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use std::{cell::Cell, rc::Rc};

const RING: f32 = 36.0;
/// How much of the theme's sheet covers the glass at rest: enough to read on any wallpaper.
const REST_FACE: f32 = 0.85;
const PAD: f32 = 10.0;
/// Under the last share, so it sits clear of where the bar rounds off.
const FOOT: f32 = 14.0;
const GAP: f32 = 12.0;
/// From a ring down to its share.
const DROP: f32 = 6.0;
/// A line of the bar's 12-point words: a ring's share, and the name under it.
const LINE: f32 = 17.0;
const WIDTH: f32 = RING + 16.0;
const CORNER: f32 = 22.0;
/// The concave curves at both ends where the bar flows into the screen's edge.
const FILLET: f32 = 14.0;
/// The minimum margin from Rune's top placement origin.
const TOP: f32 = 40.0;
const FADE: Duration = Duration::from_millis(250);
/// The page sits this far in from the curves at the card's ends.
const INSET: f32 = 14.0;
/// The most of the page the card shows at once; the rest scrolls.
const PAGE: f32 = 640.0;
/// The grip on the slab's inner edge, as a widget's resize handle: a 4 × 40 bar in a strip
/// this wide the window reaches past the slab by.
const LEFT: f32 = 11.0;
const GRIP: f32 = 48.0;
/// While the card is open, how often a press outside it is looked for.
const OUTSIDE: Duration = Duration::from_millis(50);
/// How long the bar takes to grow into the card, or the card to fold back.
const GROW: Duration = Duration::from_millis(280);
/// A click waits this long for a second one: a double-click opens Genmubot, not the card.
const SINGLE: Duration = Duration::from_millis(250);
/// A wheel turn this long over the collapsed bar moves it to the next computer's limits.
const NOTCH: f32 = 40.0;
/// How long the computer's name shows on the bar after it moved to it.
const NAMED: Duration = Duration::from_secs(1);

/// The overlay window's top and size, and where the glass slab sits in it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Geo {
    top: f32,
    size: (f32, f32),
    slab: [f32; 4],
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Ring {
    pub(crate) key: String,
    pub(crate) provider: String,
    pub(crate) display_label: String,
    /// The mark inside the ring: the CLI's, or Gemini's for Antigravity's Gemini pool.
    mark: String,
    /// Named under the share: the window ("5 hours", "Weekly"), or a model with its own limit,
    /// such as Claude Fable.
    name: Option<String>,
    pub(crate) color: String,
    pub(crate) left: u8,
    tip: String,
}

pub(crate) struct Edge {
    rings: Vec<Ring>,
    main: AppHandle<State>,
    handle: Option<rune::OverlayHandle<Edge>>,
    /// Points from Rune's top placement origin, and where in the bar the pointer took hold of it.
    at: f32,
    grab: f32,
    /// How far this press has dragged, so letting go after a drag doesn't open the page.
    moved: f32,
    place: PathBuf,
    /// The overlay's window, for cutting its glass to shape, tagged with a creation generation
    /// so recreated panels are always re-masked even if AppKit reuses a window number.
    #[cfg(target_os = "macos")]
    window: Rc<Cell<Option<(u64, u32)>>>,
    /// Whether the macOS scroll-wheel monitor has been installed for this bar.
    #[cfg(target_os = "macos")]
    wheel_watched: bool,
    /// Whether the bar is currently requested visible (true after fade_in, false after fade_out).
    visible: bool,
    /// The window as last cut: the window identity, the slab, and whether the grip was out.
    shaped: Option<(u64, (Geo, bool))>,
    /// The overlay's window, found by its title.
    #[cfg(target_os = "windows")]
    hwnd: Option<windows_sys::Win32::Foundation::HWND>,
    /// The main window's usage page data, which the card draws as the main window would, and
    /// the page's height as it laid out.
    view: State,
    page_revision: u64,
    body: f32,
    /// How far the card's page is scrolled and can go, as last laid out or a wheel turn since
    /// asked: Rune's overlays drop the wheel, so the system's is fed to [`Edge::wheel`].
    scrolled: Rc<Cell<[f32; 2]>>,
    /// Whether the card is wanted, and how far it has grown: 0 the bar, 1 the card.
    open: bool,
    grow: f32,
    /// Where `grow` set off from, and when.
    from: Option<(f32, Instant)>,
    /// A click waiting to see whether a second makes it a double-click, and the last double.
    pending: Option<Instant>,
    doubled: Option<Instant>,
    geo: Geo,
    /// Whether the pointer is over the bar or card, which slides the zoom key out of the edge.
    hover: bool,
    /// Watches for mouse presses anywhere on screen without stealing them from other overlays.
    press_watch: PressWatch,
    /// Whose limits the rings are (work computers), None for the primary's; when the wheel last
    /// moved them, which names it for [`NAMED`]; and the turn not yet a notch.
    computer: Option<String>,
    named: Option<Instant>,
    turned: f32,
}

/// What the edge shows of the main window's state: the rings, and while the card is open the
/// usage page's data.
/// The main window's look, so the card is drawn as its usage sheet is.
#[derive(Clone, PartialEq)]
pub(super) struct Look {
    theme_mode: String,
    glass_mode: String,
    flow_palette: String,
    glass_clay: String,
    glass_solid: String,
    glass_tint: f32,
    glass_colors: Vec<String>,
    font_size: f32,
    ui_size: f32,
}

impl Look {
    pub(super) fn of(s: &State) -> Self {
        Self {
            theme_mode: s.theme_mode.clone(),
            glass_mode: s.glass_mode.clone(),
            flow_palette: s.flow_palette.clone(),
            glass_clay: s.glass_clay.clone(),
            glass_solid: s.glass_solid.clone(),
            glass_tint: s.glass_tint,
            glass_colors: s.glass_colors.clone(),
            font_size: s.font_size,
            ui_size: s.ui_size,
        }
    }

    pub(super) fn apply(self, s: &mut State) {
        s.theme_mode = self.theme_mode;
        s.glass_mode = self.glass_mode;
        s.flow_palette = self.flow_palette;
        s.glass_clay = self.glass_clay;
        s.glass_solid = self.glass_solid;
        s.glass_tint = self.glass_tint;
        s.glass_colors = self.glass_colors;
        s.font_size = self.font_size;
        s.ui_size = self.ui_size;
    }
}

#[derive(Clone, PartialEq)]
struct Shown {
    look: Look,
    rings: Vec<Ring>,
    limits: Value,
    today: Value,
    report: Value,
    error: Option<String>,
    days: u32,
    unit: crate::model::UsageUnit,
    breakdown: crate::model::UsageBreakdown,
    tokens_open: bool,
    today_open: bool,
    active_bar: Option<usize>,
    wide: bool,
    export_busy: bool,
    boot: Value,
    bots: Vec<Value>,
    computer: Option<String>,
}

pub(crate) struct Bar {
    handle: rune::OverlayHandle<Edge>,
    last: Option<Shown>,
    /// The setting lives on this computer only: a screen's edge is no other device's business,
    /// and a synced key would break older clients that refuse keys they don't know.
    file: PathBuf,
    saved: Option<bool>,
}

/// One window of a limit: what is left of it, and what the ring says of it under the pointer.
fn window(row: &Value, name: &str) -> Option<(u8, String)> {
    let left = row["left"].as_i64()?.clamp(0, 100) as u8;
    let label = row["label"].as_str().unwrap_or_default();
    let tip = genmubot_client_core::i18n::t_server(&format!("{name} {label}：剩 {left}%"));
    Some((left, tip))
}

fn limiting_window(group: &Value, name: &str) -> Option<(u8, String)> {
    let rows = group["rows"].as_array()?.iter();
    rows.filter_map(|row| window(row, name))
        .min_by_key(|(left, _)| *left)
}

/// The API translates each window's label separately. Use it for both the tray and the edge.
pub(super) fn account_tip(board: &Value, bar: &Value) -> Option<String> {
    let provider = bar["provider"].as_str()?;
    let group = board["groups"].as_array().and_then(|groups| {
        groups
            .iter()
            .find(|group| group["id"].as_str() == Some(provider))
    });
    group
        .and_then(|group| limiting_window(group, group["name"].as_str().unwrap_or(provider)))
        .map(|(_, tip)| tip)
        .or_else(|| bar["tip"].as_str().map(str::to_owned))
}

/// The rings from the usage board's `groups`, a CLI's together: one for each window of its
/// account-wide limit (5 hours, Weekly) and of each Antigravity pool, named by the window, and one
/// for each model's own limit (ids like `claude:Fable`) at its lowest window, named by the model.
pub(crate) fn rings(board: &Value) -> Vec<Ring> {
    let mut rings: Vec<Ring> = Vec::new();
    for group in board["groups"].as_array().into_iter().flatten() {
        let Some(id) = group["id"].as_str() else {
            continue;
        };
        let (provider, model) = id.split_once(':').unwrap_or((id, ""));
        let title = group["name"].as_str().unwrap_or(id);
        // Antigravity's group key is an internal ID; its name says whose models the pool is.
        let pool = title.strip_prefix("Antigravity · ");
        let ring = |key: String,
                    display_label: String,
                    name: Option<String>,
                    (left, tip): (u8, String)| {
            Ring {
                key,
                provider: provider.to_owned(),
                display_label,
                mark: if pool == Some("Gemini") {
                    "gemini"
                } else {
                    provider
                }
                .to_owned(),
                name,
                color: group["color"].as_str().unwrap_or_default().to_owned(),
                left,
                tip,
            }
        };
        let found: Vec<Ring> = if model.is_empty() || provider == "antigravity" {
            let rows = group["rows"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            let row_count = rows.len();
            rows.iter()
                .filter_map(|row| {
                    let label = row["label"].as_str().unwrap_or_default();
                    let name = (!label.is_empty()).then(|| label.to_owned());
                    let key = if label.is_empty() {
                        id.to_owned()
                    } else {
                        format!("{id}#{label}")
                    };
                    let display_label = match pool {
                        Some(pool_name) if row_count > 1 && !label.is_empty() => {
                            format!("{pool_name} · {label}")
                        }
                        Some(pool_name) => pool_name.to_owned(),
                        None if !label.is_empty() => label.to_owned(),
                        None => title.to_owned(),
                    };
                    Some(ring(key, display_label, name, window(row, title)?))
                })
                .collect()
        } else {
            let name = Some(model.to_owned());
            limiting_window(group, title)
                .map(|window| ring(id.to_owned(), model.to_owned(), name, window))
                .into_iter()
                .collect()
        };
        let after = rings.iter().rposition(|ring| ring.provider == provider);
        let at = after.map_or(rings.len(), |at| at + 1);
        rings.splice(at..at, found);
    }
    rings
}

/// Rings left after applying the user's per-provider and per-ring edge-bar visibility filter.
pub(crate) fn visible_rings(board: &Value, hidden: &[String]) -> Vec<Ring> {
    rings(board)
        .into_iter()
        .filter(|ring| {
            !hidden
                .iter()
                .any(|entry| entry == &ring.provider || entry == &ring.key)
        })
        .collect()
}

/// All quota rings reported for `provider`, for granular toggles in Model Providers settings.
/// Each item is `(ring_key, display_label, left_percent, color)`.
pub(crate) fn provider_ring_choices(
    board: &Value,
    provider: &str,
) -> Vec<(String, String, u8, String)> {
    rings(board)
        .into_iter()
        .filter(|ring| ring.provider == provider)
        .map(|ring| (ring.key, ring.display_label, ring.left, ring.color))
        .collect()
}

/// Whether the persisted toggle file enables this feature (default on when absent).
fn saved_enabled(file: &std::path::Path) -> bool {
    std::fs::read_to_string(file).map_or(true, |kept| kept.trim() != "off")
}

/// The first turn takes what this computer saved, on when nothing is (an empty file is an
/// older "on"); a later flip of the switch is written down.
pub(super) fn remember(file: &std::path::Path, saved: &mut Option<bool>, on: &mut bool) {
    match *saved {
        None => *on = saved_enabled(file),
        Some(was) if was != *on => {
            let _ = std::fs::write(file, if *on { "on" } else { "off" });
        }
        Some(_) => {}
    }
    *saved = Some(*on);
}

fn height(rings: &[Ring]) -> f32 {
    let named = rings.iter().filter(|ring| ring.name.is_some()).count() as f32;
    let rings = rings.len().max(1) as f32;
    let ring = RING + DROP + LINE;
    FILLET * 2.0 + PAD + FOOT + rings * ring + (rings - 1.0) * GAP + named * LINE
}

/// The rings a screen with `room` points under the top margin can show: named while the names
/// fit, bare when they do not (a ring's tip still says whose window it is), and no more of them
/// than fit even so.
fn fitted(mut rings: Vec<Ring>, room: f32) -> Vec<Ring> {
    if height(&rings) > room {
        for ring in &mut rings {
            ring.name = None;
        }
    }
    // Known limit: the rings past the screen's foot are left off the bar; the card behind a click
    // still lists every window. Scroll the bar if short screens with this many limits turn up.
    while rings.len() > 1 && height(&rings) > room {
        rings.pop();
    }
    rings
}

/// Keeps the bar within its placement bounds.
fn fit_with_limit(at: f32, bottom: Option<f32>) -> f32 {
    at.min(bottom.unwrap_or(f32::MAX)).max(TOP)
}

#[cfg(any(target_os = "windows", test))]
fn windows_bottom_margin(top: i32, bottom: i32, scale: f64, height: f32) -> f32 {
    // Rune rounds the window's margin and height separately in physical pixels.
    let height_px = (f64::from(height) * scale).round();
    ((f64::from(bottom - top) - height_px) / scale) as f32
}

enum Seg {
    Line([f32; 2]),
    Curve([f32; 2], [f32; 2], [f32; 2]),
}

/// The bar's outline from the screen edge's top: in along a concave curve, down the rounded
/// front, and back out the same way. The same upside down, so either y axis draws it.
fn outline(width: f32, height: f32) -> Vec<Seg> {
    // A quarter circle from `a` to `b` about `c`.
    let quarter = |a: [f32; 2], b: [f32; 2], c: [f32; 2]| {
        let k = 0.552_284_8;
        Seg::Curve(
            [a[0] + k * (b[0] - c[0]), a[1] + k * (b[1] - c[1])],
            [b[0] + k * (a[0] - c[0]), b[1] + k * (a[1] - c[1])],
            b,
        )
    };
    let (w, f, r) = (width, FILLET, CORNER);
    let (top, bottom) = (f, height - f);
    vec![
        Seg::Line([w, 0.0]),
        Seg::Line([w, height]),
        quarter([w, height], [w - f, bottom], [w - f, height]),
        Seg::Line([r, bottom]),
        quarter([r, bottom], [0.0, bottom - r], [r, bottom - r]),
        Seg::Line([0.0, top + r]),
        quarter([0.0, top + r], [r, top], [r, top + r]),
        Seg::Line([w - f, top]),
        quarter([w - f, top], [w, 0.0], [w - f, 0.0]),
    ]
}

pub(crate) fn install(
    app: &mut App<State>,
    main: AppHandle<State>,
    profile: &std::path::Path,
) -> Bar {
    let file = profile.join("usage-edge");
    let place = profile.join("usage-edge-at");
    // Below the menu bar and a window's title bar, clear of the top corner, until moved.
    let saved = std::fs::read_to_string(&place)
        .ok()
        .and_then(|at| at.trim().parse().ok())
        .unwrap_or(120.0_f32);
    // On Windows, the first ring update fits the saved position after Rune enables DPI awareness.
    #[cfg(target_os = "windows")]
    let at = saved.max(TOP);
    #[cfg(not(target_os = "windows"))]
    let at = fit_with_limit(saved, bottom_margin(height(&[])));
    let spec = rune::OverlaySpec::new("Genmubot usage", (LEFT + WIDTH, height(&[])), view)
        .edge(rune::ScreenEdge::Top)
        .margin(at)
        .align(rune::Align::End)
        // Flush with the screen's edge, which the bar is pressed against.
        .inset(0.0)
        .interactive(true)
        .options(rune::OverlayOptions {
            input: rune::OverlayInput::Regions,
            ..Default::default()
        })
        // Dormant while hidden: creates no native window or GPU surface until shown, so live
        // Settings toggles work immediately without startup overhead when disabled.
        .release_gpu_when_hidden();
    #[cfg(target_os = "macos")]
    let (spec, window) = {
        let window = Rc::new(Cell::new(None));
        let created = window.clone();
        let mut generation = 0u64;
        (
            spec.on_created(move |made| {
                generation = generation.wrapping_add(1);
                created.set(made.window_number.map(|n| (generation, n)));
            }),
            window,
        )
    };
    let handle = app.overlay(
        spec.poll(tick),
        Edge::new(
            main,
            at,
            place,
            #[cfg(target_os = "macos")]
            window,
        ),
    );
    let own = handle.clone();
    handle.update(move |edge, _| edge.handle = Some(own));
    Bar {
        handle,
        last: None,
        file,
        saved: None,
    }
}

impl Bar {
    /// Shows what the board says while the setting is on, and nothing otherwise. Cheap when
    /// nothing changed, so the desktop poll calls it every turn.
    pub(crate) fn sync(&mut self, state: &mut State) {
        remember(&self.file, &mut self.saved, &mut state.usage_edge);
        // Another desktop's limits while it is online; the primary's until they are read.
        let desktops = state.online_desktops();
        let computer = state.usage_edge_computer.as_ref().and_then(|id| {
            desktops
                .iter()
                .find(|(online, _)| online == id)
                .map(|(_, name)| name.clone())
        });
        if computer.is_none() {
            state.usage_edge_computer = None;
        }
        let theirs = computer
            .as_ref()
            .and_then(|_| state.panel_cache.get(&state.edge_limits()).cloned());
        // Nothing of that desktop's to draw (no visible subscription there): back to the primary's.
        if theirs
            .as_ref()
            .is_some_and(|board| visible_rings(board, &state.usage_edge_hidden).is_empty())
        {
            state.usage_edge_computer = None;
        }
        // Not read yet, or not readable: the primary's, shown as the primary's.
        let theirs =
            theirs.filter(|board| !visible_rings(board, &state.usage_edge_hidden).is_empty());
        let computer = computer.filter(|_| theirs.is_some());
        let board = theirs
            .or_else(|| state.panel_cache.get(crate::model::USAGE_LIMITS).cloned())
            .unwrap_or(Value::Null);
        let shown = visible_rings(&board, &state.usage_edge_hidden);
        if shown.is_empty() || !state.usage_edge || !state.ready {
            state.usage.edge = false;
        }
        let wanted = (state.usage_edge && state.ready && !shown.is_empty()).then(|| {
            let mut wanted = Shown {
                look: Look::of(state),
                rings: shown,
                limits: board,
                today: Value::Null,
                report: Value::Null,
                error: None,
                days: state.usage.days,
                unit: state.usage.unit,
                breakdown: state.usage.breakdown,
                tokens_open: state.usage.tokens_open,
                today_open: state.usage.today_open,
                active_bar: state.usage.active_bar,
                wide: state.usage.wide,
                export_busy: state.usage.export_busy,
                boot: Value::Null,
                bots: Vec::new(),
                computer,
            };
            // The page's data is copied only while the card shows it.
            if state.usage.edge {
                wanted.today = state
                    .panel_cache
                    .get(crate::model::USAGE_TODAY)
                    .cloned()
                    .unwrap_or_default();
                wanted.report = state.usage.report.clone();
                wanted.error = state.usage.error.clone();
                wanted.boot = serde_json::json!({
                    "currency": state.boot["currency"],
                    "rates": state.boot["rates"],
                    "team": state.boot["team"],
                });
                wanted.bots = state
                    .bots
                    .iter()
                    .map(|bot| {
                        serde_json::json!({
                            "id": bot["id"], "provider": bot["provider"],
                            "avatar_shape": bot["avatar_shape"], "avatar_angle": bot["avatar_angle"],
                            "avatar_material": bot["avatar_material"], "avatar_body": bot["avatar_body"],
                            "avatar_face": bot["avatar_face"], "avatar_emoji": bot["avatar_emoji"],
                        })
                    })
                    .collect();
            }
            wanted
        });
        if wanted == self.last {
            return;
        }
        match &wanted {
            Some(shown) => {
                let shown = shown.clone();
                let reveal = self.last.is_none();
                self.handle.update(move |edge, tx| {
                    edge.visible = true;
                    #[cfg(target_os = "macos")]
                    if !edge.wheel_watched
                        && let Some(turn) = edge.handle.clone()
                    {
                        edge.wheel_watched = true;
                        mac::watch_wheel(edge.window.clone(), move |dy| {
                            turn.update(move |edge, tx| edge.wheel(dy, tx))
                        });
                    }
                    if edge.computer != shown.computer {
                        edge.named = (!reveal).then(Instant::now);
                        edge.computer = shown.computer.clone();
                        tx.wake_after(Duration::ZERO);
                    }
                    // Only a changed snapshot invalidates the page, never the moving clip.
                    edge.page_revision = edge.page_revision.wrapping_add(1);
                    let view = &mut edge.view;
                    if edge.open && view.usage.today_open != shown.today_open {
                        tx.animated();
                        if shown.today_open {
                            tx.scroll_into_view("usage-today");
                        }
                    }
                    shown.look.apply(view);
                    view.panel_cache
                        .insert(crate::model::USAGE_LIMITS.into(), shown.limits);
                    view.panel_cache
                        .insert(crate::model::USAGE_TODAY.into(), shown.today);
                    view.usage.report = shown.report;
                    view.usage.error = shown.error;
                    view.usage.days = shown.days;
                    view.usage.unit = shown.unit;
                    view.usage.breakdown = shown.breakdown;
                    view.usage.tokens_open = shown.tokens_open;
                    view.usage.today_open = shown.today_open;
                    view.usage.active_bar = shown.active_bar;
                    view.usage.wide = shown.wide;
                    view.usage.export_busy = shown.export_busy;
                    view.boot = shown.boot;
                    view.bots = shown.bots;
                    edge.set_rings(shown.rings, bottom_margin);
                    // Queue placement and visibility together for Rune's next turn.
                    if reveal && let Some(handle) = &edge.handle {
                        handle.fade_in(FADE);
                    }
                });
            }
            None => self.handle.update_if(|edge, _| {
                edge.visible = false;
                if let Some(handle) = &edge.handle {
                    handle.fade_out(FADE);
                }
                // Shown again, it comes back as the bar. Keep native window/HWND tracking intact
                // while fade_out runs so canceling fade_out via fade_in never loses the live handle.
                (edge.open, edge.grow, edge.from, edge.pending) = (false, 0.0, None, None);
                edge.place(bottom_margin);
                false
            }),
        }
        self.last = wanted;
    }
}

/// Eases in and out, so the slab sets off and settles gently.
fn ease(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

impl crate::view::panels::usage::Host for Edge {
    fn usage_state(&self) -> &State {
        &self.view
    }
    fn on_main(&mut self, f: impl FnOnce(&mut State) + Send + 'static) {
        self.main.update(move |s, _| f(s));
    }
    fn edit_mut(&mut self, key: &str) -> &mut rune::TextEdit {
        self.view.edit_mut(key)
    }
}

impl Edge {
    fn new(
        main: AppHandle<State>,
        at: f32,
        place: PathBuf,
        #[cfg(target_os = "macos")] window: Rc<Cell<Option<(u64, u32)>>>,
    ) -> Self {
        let bar = height(&[]);
        Edge {
            rings: Vec::new(),
            main,
            handle: None,
            at,
            grab: 0.0,
            moved: 0.0,
            place,
            #[cfg(target_os = "macos")]
            window,
            #[cfg(target_os = "macos")]
            wheel_watched: false,
            visible: false,
            shaped: None,
            #[cfg(target_os = "windows")]
            hwnd: None,
            view: State::default(),
            page_revision: 0,
            body: PAGE,
            scrolled: Rc::default(),
            open: false,
            grow: 0.0,
            from: None,
            pending: None,
            doubled: None,
            hover: false,
            press_watch: PressWatch::default(),
            computer: None,
            named: None,
            turned: 0.0,
            geo: Geo {
                top: at,
                size: (LEFT + WIDTH, bar),
                slab: [LEFT, 0.0, WIDTH, bar],
            },
        }
    }

    fn set_rings(&mut self, rings: Vec<Ring>, bottom: impl Fn(f32) -> Option<f32>) {
        let rings = fitted(rings, bottom(0.0).map_or(f32::MAX, |most| most - TOP));
        self.at = fit_with_limit(self.at, bottom(height(&rings)));
        self.rings = rings;
        self.place(bottom);
    }

    /// Where the window and the slab are at `grow`: the bar's top stays put and the card's is
    /// kept on screen, the slab growing left from the bezel and from one top to the other.
    fn layout(&self, bottom: impl Fn(f32) -> Option<f32>) -> Geo {
        let bar = height(&self.rings);
        let bar_top = fit_with_limit(self.at, bottom(bar));
        if self.grow == 0.0 && !self.open {
            return Geo {
                top: bar_top,
                size: (LEFT + WIDTH, bar),
                slab: [LEFT, 0.0, WIDTH, bar],
            };
        }
        let card = self.page(&bottom) + 2.0 * (FILLET + INSET);
        let card_top = fit_with_limit(self.at, bottom(card));
        let top = bar_top.min(card_top);
        let e = ease(self.grow);
        let wide = self.card();
        let width = lerp(WIDTH, wide, e);
        Geo {
            top,
            size: (LEFT + wide, (bar_top + bar).max(card_top + card) - top),
            slab: [
                LEFT + wide - width,
                lerp(bar_top, card_top, e) - top,
                width,
                lerp(bar, card, e),
            ],
        }
    }

    /// The usage page the bar grows into, as wide as the main window's usage sheet, widened
    /// or not as it is there.
    fn card(&self) -> f32 {
        fit_card(
            crate::view::panels::usage::sheet(&self.view),
            screen_width(),
        )
    }

    /// How tall the card shows the page: all of it, or as much as the screen holds, scrolling.
    fn page(&self, bottom: impl Fn(f32) -> Option<f32>) -> f32 {
        let room = bottom(0.0).map_or(f32::MAX, |most| most - TOP - 2.0 * (FILLET + INSET));
        self.body.min(room.clamp(0.0, PAGE))
    }

    /// Moves and sizes the window to the slab's place now, when that changed.
    fn place(&mut self, bottom: impl Fn(f32) -> Option<f32>) {
        let next = self.layout(bottom);
        if let Some(handle) = &self.handle {
            if next.size != self.geo.size {
                handle.resize(next.size);
            }
            if next.top != self.geo.top {
                handle.place(rune::ScreenEdge::Top, next.top);
            }
        }
        self.geo = next;
    }

    fn show_grip(&self) -> bool {
        self.hover && !self.open && self.grow == 0.0
    }

    fn set_open(&mut self, open: bool) {
        self.pending = None;
        if self.open != open {
            self.open = open;
            self.press_watch.reset();
            self.from = Some((self.grow, Instant::now()));
            if open {
                self.main.update(|s, _| {
                    s.usage.edge = true;
                    s.read_usage_panel();
                });
            }
        }
    }

    /// A click on the bar: the card opens once no second click follows. A click on the card
    /// does nothing.
    fn press(&mut self) {
        if self.moved > 0.0 || self.open {
            return;
        }
        // The second click of a double-click, before or after the double itself is told.
        let doubled = self.doubled.is_some_and(|at| at.elapsed() < SINGLE);
        if self.pending.take().is_none() && !doubled {
            self.pending = Some(Instant::now());
        }
    }

    /// A wheel turn of `dy` points over the open card, up positive as Rune reads the wheel.
    /// Over the collapsed bar, each notch moves the rings to the next computer's limits, up to
    /// the one before.
    fn wheel(&mut self, dy: f32, tx: &mut rune::Tx) {
        if !self.open {
            self.turned += dy;
            if self.turned.abs() >= NOTCH {
                let step = if self.turned > 0.0 { -1 } else { 1 };
                self.turned = 0.0;
                self.main.update(move |s, _| s.turn_edge_computer(step));
            }
            return;
        }
        let [at, most] = self.scrolled.get();
        let to = (at - dy).clamp(0.0, most);
        self.scrolled.set([to, most]);
        tx.scroll_to_instant("usage-edge-card", 0.0, to);
    }

    /// A button down while the pointer is off the card is a click somewhere else: fold it.
    fn outside(&mut self, pressed: bool) {
        if self.open && pressed && !self.hover {
            self.set_open(false);
        }
    }

    fn double(&mut self) {
        self.pending = None;
        self.doubled = Some(Instant::now());
        self.main.open();
    }

    /// Opens the card once a click has waited out a double-click, and moves `grow` along. True
    /// while the slab is on its way.
    fn advance(&mut self) -> bool {
        if self.pending.is_some_and(|at| at.elapsed() >= SINGLE) {
            self.set_open(true);
        }
        let Some((from, start)) = self.from else {
            return false;
        };
        let to = if self.open { 1.0 } else { 0.0 };
        let span = GROW.as_secs_f32() * (to - from).abs();
        let t = if span == 0.0 || self.view.motion.reduced_motion() {
            1.0
        } else {
            (start.elapsed().as_secs_f32() / span).min(1.0)
        };
        self.grow = lerp(from, to, t);
        if t >= 1.0 {
            self.from = None;
            // Releasing the report earlier swaps in the loading row mid-fold.
            if !self.open {
                self.main.update(|s, _| s.usage.edge = false);
            }
        }
        true
    }
}

fn arc(r: f32, from: f32, to: f32) -> Vec<[f32; 2]> {
    let c = RING / 2.0;
    let steps = ((to - from).abs() / std::f32::consts::TAU * 64.0)
        .ceil()
        .max(2.0) as usize;
    (0..=steps)
        .map(|i| {
            let a = from + (to - from) * i as f32 / steps as f32;
            [c + r * a.cos(), c + r * a.sin()]
        })
        .collect()
}

/// A ring of what is left from twelve o'clock, drawn on whenever the share changes; the CLI's
/// mark inside and the share under it.
fn ring(k: &rune_kit::Kit, ring: &Ring) -> El {
    use std::f32::consts::{FRAC_PI_2, TAU};
    let tone = crate::theme::parse(&ring.color).unwrap_or(k.c.bg_accent);
    let share = f32::from(ring.left) / 100.0;
    let (r, line) = (RING / 2.0 - 3.0, 3.5);
    let track = Shape::new().stroke_with(
        arc(r, 0.0, TAU),
        true,
        line,
        rune::LineCap::Round,
        k.c.text_base.alpha(0.18),
    );
    let mut fill = Shape::new();
    if share > 0.0 {
        fill = fill.stroke(arc(r, -FRAC_PI_2, -FRAC_PI_2 + share * TAU), line, tone);
    }
    // The usage page's colours: red at 10% or less, amber at 25% or less.
    let ink = match ring.left {
        0..=10 => crate::theme::danger(k),
        11..=25 => k.c.warning.fg,
        _ => k.c.text_base,
    };
    let share = text(format!("{}%", ring.left))
        .font(crate::theme::tnum(crate::theme::font(k, 12.0, 500.0)))
        .color(ink)
        .a11y_hidden();
    let name = ring.name.as_ref().map(|name| {
        text(name.clone())
            .font(crate::theme::font(k, 12.0, 400.0))
            .color(k.c.text_muted)
            .max_w(WIDTH - 8.0)
            .max_lines(1)
            .truncate()
            .a11y_hidden()
    });
    col()
        .gap(DROP)
        .items_center()
        .role("progressbar")
        .label(ring.tip.clone())
        .child(
            row()
                .size(RING, RING)
                .center()
                .child(canvas(track).size(RING, RING).absolute(0.0, 0.0))
                .child(
                    canvas(fill)
                        .size(RING, RING)
                        .absolute(0.0, 0.0)
                        // A new share mounts a new arc, which traces itself in.
                        .key(format!("{}-{:?}-{}", ring.mark, ring.name, ring.left))
                        .transition(rune::Transition::draw()),
                )
                .child(crate::view::panels::provider_mark(&ring.mark, k)),
        )
        .child(col().items_center().child(share).children(name))
}

/// Each frame: opens the card after a lone click, grows or folds the slab, and cuts the
/// overlay's glass to the slab's outline wherever it now is.
fn tick(edge: &mut Edge, _: f64, tx: &mut rune::Tx) -> bool {
    if let Some(at) = edge.pending {
        tx.wake_after(SINGLE.saturating_sub(at.elapsed()));
    }
    let unnamed = edge.named.is_some_and(|at| at.elapsed() >= NAMED);
    if unnamed {
        edge.named = None;
    } else if let Some(at) = edge.named {
        tx.wake_after(NAMED.saturating_sub(at.elapsed()));
    }
    let moving = edge.advance();
    if moving {
        // The native mask and the view already follow the same eased position.
        tx.instant();
        edge.place(bottom_margin);
    }
    // A press anywhere but the card folds it: other apps' windows don't tell this one. The
    // first look after opening only baselines the count, ignoring the click that opened it too.
    if edge.open {
        let pressed = edge.press_watch.check();
        edge.outside(pressed);
        tx.wake_after(OUTSIDE);
    } else {
        edge.press_watch.reset();
    }
    // Ask for the next display frame, including when the outside press just started a fold.
    if edge.from.is_some() {
        tx.wake_after(Duration::ZERO);
    }
    if edge.visible {
        let shape = (edge.geo, cfg!(target_os = "windows") && edge.show_grip());
        #[cfg(target_os = "macos")]
        let done = match edge.window.get() {
            Some((generation, window)) => {
                if edge.shaped == Some((generation, shape)) {
                    true
                } else if mac::mask(window, edge.geo) {
                    edge.shaped = Some((generation, shape));
                    true
                } else {
                    false
                }
            }
            None => false,
        };
        #[cfg(target_os = "windows")]
        let done = {
            if edge.hwnd.is_some_and(|hwnd| !win::is_alive(hwnd)) {
                edge.hwnd = None;
                edge.shaped = None;
            }
            if edge.hwnd.is_none() {
                edge.hwnd = win::find("Genmubot usage");
                if let (Some(hwnd), Some(handle)) = (edge.hwnd, edge.handle.clone()) {
                    win::watch_wheel(hwnd, move |dy| {
                        handle.update(move |edge, tx| edge.wheel(dy, tx))
                    });
                }
            }
            match edge.hwnd {
                Some(hwnd) => {
                    let id = hwnd as usize as u64;
                    if edge.shaped == Some((id, shape)) {
                        true
                    } else {
                        let scale = windows_work_area().map_or(1.0, |(_, scale)| scale);
                        if win::cut(
                            hwnd,
                            &polygon(edge.geo),
                            edge.show_grip().then(|| key_at(edge.geo)),
                            scale,
                        ) {
                            edge.shaped = Some((id, shape));
                            true
                        } else {
                            if !win::is_alive(hwnd) {
                                edge.hwnd = None;
                                edge.shaped = None;
                            }
                            false
                        }
                    }
                }
                None => false,
            }
        };
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let done = {
            edge.shaped = Some((0, shape));
            true
        };
        if !done {
            tx.wake_after(Duration::from_millis(50));
        }
    }
    moving || unnamed
}

/// Watches for mouse presses anywhere on screen without consuming the event for other overlays.
#[derive(Default)]
pub(super) struct PressWatch {
    seen: Option<u32>,
}

impl PressWatch {
    pub(super) fn reset(&mut self) {
        self.seen = None;
    }

    /// Whether a mouse button went down anywhere on the screen since this watcher's last look, or
    /// is down now. The first look after [`reset`] only baselines the counter so the opening click
    /// is ignored.
    pub(super) fn check(&mut self) -> bool {
        self.check_with(press_state())
    }

    fn check_with(&mut self, (count, down): (u32, bool)) -> bool {
        let prev = self.seen.replace(count);
        prev.is_some_and(|prev| prev != count || down)
    }
}

/// Monotonic count of global mouse-down presses and whether any mouse button is held now.
fn press_state() -> (u32, bool) {
    #[cfg(target_os = "macos")]
    return mac::press_state();
    #[cfg(target_os = "windows")]
    return win::press_state();
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    (0, false)
}

/// The grip's centre: in the strip left of the slab, halfway down it.
fn key_at(geo: Geo) -> [f32; 2] {
    let [x, y, _, h] = geo.slab;
    [x - LEFT / 2.0, y + h / 2.0]
}

/// The slab's outline in the overlay window's points, its curves in short lines, for a window
/// region that can't hold curves.
#[cfg(any(target_os = "windows", test))]
fn polygon(geo: Geo) -> Vec<[f32; 2]> {
    let [x, y, w, h] = geo.slab;
    let mut points = vec![[w, 0.0]];
    for seg in outline(w, h) {
        let from = *points.last().unwrap();
        match seg {
            Seg::Line(p) => points.push(p),
            Seg::Curve(a, b, p) => points.extend((1..=8).map(|i| {
                let t = i as f32 / 8.0;
                let u = 1.0 - t;
                [0, 1].map(|j| {
                    u * u * u * from[j]
                        + 3.0 * u * u * t * a[j]
                        + 3.0 * u * t * t * b[j]
                        + t * t * t * p[j]
                })
            })),
        }
    }
    points
        .into_iter()
        .map(|[px, py]| [x + px, y + py])
        .collect()
}

fn drag(edge: &mut Edge, drag: &mut rune::Drag, _: &mut rune::Tx) {
    // The pointer on the screen: the drag's own points move with the bar it moves.
    let Some((y, bottom)) = drag_bounds(height(&edge.rings)) else {
        return;
    };
    match drag.phase {
        rune::Phase::Down => (edge.grab, edge.moved) = (y - edge.at, 0.0),
        rune::Phase::Move => {
            let next = fit_with_limit(y - edge.grab, Some(bottom));
            edge.moved += (next - edge.at).abs();
            edge.at = next;
            edge.place(bottom_margin);
        }
        rune::Phase::Up if edge.moved > 0.0 => {
            let _ = std::fs::write(&edge.place, edge.at.round().to_string());
        }
        rune::Phase::Up => {}
    }
}

fn usage_page(edge: &Edge, k: &rune_kit::Kit, width: f32) -> El {
    // The main window's usage sheet: its header, ranges and page, scrolling when the screen is
    // short. Its close key folds the card.
    use crate::view::panels::usage;
    let header = row()
        .key("usage-edge-header")
        .w_full()
        .h(44.0)
        .pl(20.0)
        .pr(8.0)
        .gap(4.0)
        .center_y()
        .child(
            text(crate::theme::tr("用量"))
                .font(crate::theme::title_font(&edge.view, k))
                .color(k.c.text_base)
                .grow(1.0),
        )
        .children(usage::scan_status(&edge.view, k))
        .child({
            let (label, glyph) = usage::wide_key(&edge.view);
            crate::view::icon_key::icon_key_in(
                "usage-edge-wide",
                label,
                glyph,
                28.0,
                k,
                Default::default(),
                usage::toggle_wide::<Edge>,
                |base| base,
            )
        })
        .child(crate::view::icon_key::icon_key_in(
            "usage-edge-close",
            crate::theme::tr("收起用量"),
            &crate::view::icons::X,
            28.0,
            k,
            Default::default(),
            |edge: &mut Edge| edge.set_open(false),
            |base| base,
        ));
    col()
        .w_full()
        .child(header)
        .children(usage::ranges(edge, k))
        .child(
            col()
                .w_full()
                .pt(2.0)
                .px(20.0)
                .pb(20.0)
                .child(usage::panel(edge, k, width - 40.0)),
        )
        .on_layout(|edge: &mut Edge, [.., height]| {
            if (edge.body - height).abs() > 0.5 {
                edge.body = height;
                edge.place(bottom_margin);
            }
        })
}

fn usage_card(edge: &Edge, k: &rune_kit::Kit, w: f32, opacity: f32) -> El {
    let width = edge.card();
    let version = (
        edge.page_revision,
        width.to_bits(),
        genmubot_client_core::i18n::locale(),
    );
    let page = rune::memo("usage-edge-page", version, || usage_page(edge, k, width));
    let card = crate::view::parts::scrollbar(
        k,
        col()
            .key("usage-edge-card")
            .size(width, edge.page(bottom_margin))
            .absolute(0.0, FILLET + INSET)
            .scroll(rune::ScrollSpec {
                stick_bottom: false,
            })
            .on_scroll_offset({
                let scrolled = edge.scrolled.clone();
                move |at: rune::ScrollPos| scrolled.set([at.offset[1], at.max[1]])
            })
            .child(page),
    );
    // Reveal from the leading edge. Keep the right strip for the rings until they fade.
    let visible = w - WIDTH * (2.0 * (1.0 - opacity)).min(1.0);
    let clip = col()
        .size(visible, edge.geo.slab[3])
        .absolute(0.0, 0.0)
        .clip_fade_x_edges(0.0, (width - visible).clamp(0.0, CORNER))
        .opacity(opacity)
        .child(card);
    if opacity < 0.5 { clip.inert() } else { clip }
}

fn view(edge: &Edge, cx: &mut Cx<Edge>) -> El {
    edge.view
        .motion
        .observe(edge.geo.size.0, false, cx.is_reduced_motion());
    let k = crate::theme::with_system(&edge.view, cx.system_dark());
    let Geo {
        size,
        slab: [x, y, w, h],
        ..
    } = edge.geo;
    let e = ease(edge.grow);
    // Crossfade over the middle of the travel so the glass never flashes empty.
    let detail = ease(e);
    let bar = edge.rings.iter().fold(
        col()
            .size(WIDTH, height(&edge.rings))
            .absolute(w - WIDTH, 0.0)
            .pt(FILLET + PAD)
            .pb(FILLET + FOOT)
            .gap(GAP)
            .items_center()
            .opacity((1.0 - 2.0 * detail).max(0.0)),
        |bar, shown| bar.child(ring(&k, shown)),
    );
    // The computer the wheel just moved to, over the top of the rings for a moment.
    let bar = if edge.named.is_some() {
        let name = edge
            .computer
            .clone()
            .unwrap_or_else(|| crate::theme::tr("主服务器"));
        bar.child(
            row()
                .key("usage-edge-computer")
                .w(WIDTH - 6.0)
                .absolute(3.0, FILLET)
                .py(2.0)
                .radius(crate::theme::radius::XS)
                .fill(k.c.bg_base.alpha(0.9))
                .center()
                .child(
                    text(name)
                        .font(crate::theme::font(&k, 12.0, 600.0))
                        .color(k.c.text_base)
                        .max_w(WIDTH - 12.0)
                        .max_lines(1)
                        .truncate(),
                ),
        )
    } else {
        bar
    };
    let slab = col()
        .key("usage-edge")
        .size(w, h)
        .absolute(x, y)
        .clip_corners([CORNER, 0.0, 0.0, CORNER])
        .child(bar)
        .children((edge.open || edge.grow > 0.0).then(|| usage_card(edge, &k, w, detail)))
        .hit()
        .role("button")
        .label(crate::theme::tr("用量"))
        .on_drag(drag)
        .on_press(|edge: &mut Edge, tx: &mut rune::Tx| {
            edge.press();
            if edge.pending.is_some() {
                tx.wake_after(SINGLE);
            }
        })
        .on_double_press(Edge::double);
    // The grip on the bar's inner edge, drawn as a widget's resize handle, shows under the
    // pointer: a click or a pull to the left opens the card, which folds with its close key.
    let [gx, gy] = key_at(edge.geo);
    // Its own hit region: the overlay takes input only there, so without it a click on the
    // grip fell through to whatever is under it, and the hover that shows it was lost.
    let zoom = rune::el()
        .key("usage-edge-zoom")
        .hit()
        .role("button")
        .label(crate::theme::tr("展开用量"))
        .size(LEFT, GRIP)
        .absolute(gx - LEFT / 2.0, gy - GRIP / 2.0)
        .center()
        .cursor(rune::Cursor::ResizeColumn)
        .child(crate::view::parts::resize_bar(&k, true, true))
        .transition(rune::Transition::opacity())
        .on_drag(|edge: &mut Edge, drag: &mut rune::Drag, _: &mut rune::Tx| {
            if drag.phase == rune::Phase::Move && drag.dx < -LEFT {
                edge.set_open(true);
            }
        })
        .on_press(|edge: &mut Edge| edge.set_open(true));
    let native = crate::theme::native_glass(&edge.view);
    let root = rune::el().size(size.0, size.1);
    // The Mac mask cuts the material to the slab. Other looks paint just the outline.
    let root = if native {
        root.child(
            row()
                .size(w + CORNER, h)
                .absolute(x, y)
                .radius(CORNER)
                .system_material(rune::SystemMaterial::Glass),
        )
    } else {
        root
    };
    let face = crate::theme::sheet(&edge.view, &k);
    let root = root.child(
        canvas(Shape::new().fill_path(&path(&outline(w, h), w), face))
            .size(w, h)
            .absolute(x, y)
            .opacity(if native {
                REST_FACE + (1.0 - REST_FACE) * e
            } else {
                1.0
            }),
    );
    let hovered = rune::el()
        .size(size.0, size.1)
        .absolute(0.0, 0.0)
        .child(slab)
        .on_hover_change(|edge: &mut Edge, inside, _| edge.hover = inside);
    root.child(if edge.show_grip() {
        hovered.child(zoom)
    } else {
        hovered
    })
}

fn path(outline: &[Seg], width: f32) -> rune::Path {
    let mut path = rune::Path::new().move_to([width, 0.0]);
    for seg in outline {
        path = match *seg {
            Seg::Line(p) => path.line_to(p),
            Seg::Curve(a, b, p) => path.cubic_to(a, b, p),
        };
    }
    path.close()
}

/// The card no wider than the screen leaves room for, beside the bar's left margin.
fn fit_card(sheet: f32, screen: Option<f32>) -> f32 {
    screen.map_or(sheet, |w| sheet.min(w - LEFT - 2.0 * INSET).max(0.0))
}

#[cfg(target_os = "macos")]
fn screen_width() -> Option<f32> {
    Some(mac::screen_width())
}

#[cfg(target_os = "windows")]
fn screen_width() -> Option<f32> {
    let (work, scale) = windows_work_area()?;
    Some((f64::from(work.right - work.left) / scale) as f32)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn screen_width() -> Option<f32> {
    None
}

#[cfg(target_os = "macos")]
fn bottom_margin(height: f32) -> Option<f32> {
    Some(mac::screen_height() - height)
}

#[cfg(target_os = "macos")]
fn drag_bounds(height: f32) -> Option<(f32, f32)> {
    Some((mac::pointer()?[1], mac::screen_height() - height))
}

/// The main display in points (on Windows its work area): what a new window should fit in.
pub(crate) fn screen() -> Option<(f32, f32)> {
    #[cfg(target_os = "macos")]
    {
        Some((mac::screen_width(), mac::screen_height()))
    }
    #[cfg(target_os = "windows")]
    {
        let (work, scale) = windows_work_area()?;
        Some((
            (f64::from(work.right - work.left) / scale) as f32,
            (f64::from(work.bottom - work.top) / scale) as f32,
        ))
    }
}

#[cfg(target_os = "windows")]
fn windows_work_area() -> Option<(windows_sys::Win32::Foundation::RECT, f64)> {
    use windows_sys::Win32::{
        Foundation::{POINT, S_OK},
        Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint},
        UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
    };
    // SAFETY: the desktop origin selects the primary monitor, as it does in Rune's winit backend.
    let monitor = unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: the struct size is set and the output storage is valid for the call.
    if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
        return None;
    }
    let (mut dpi_x, mut dpi_y) = (0, 0);
    // SAFETY: this is the same monitor handle and both outputs are valid for the call.
    let status = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
    let dpi = if status == S_OK && dpi_x > 0 {
        dpi_x
    } else {
        96
    };
    Some((info.rcWork, f64::from(dpi) / 96.0))
}

#[cfg(target_os = "windows")]
fn bottom_margin(height: f32) -> Option<f32> {
    let (work, scale) = windows_work_area()?;
    Some(windows_bottom_margin(work.top, work.bottom, scale, height))
}

#[cfg(target_os = "windows")]
fn drag_bounds(height: f32) -> Option<(f32, f32)> {
    let (work, scale) = windows_work_area()?;
    Some((
        pointer()?[1],
        windows_bottom_margin(work.top, work.bottom, scale, height),
    ))
}

#[cfg(target_os = "windows")]
fn pointer() -> Option<[f32; 2]> {
    use windows_sys::Win32::{Foundation::POINT, UI::WindowsAndMessaging::GetCursorPos};
    let (work, scale) = windows_work_area()?;
    let mut at = POINT::default();
    // SAFETY: GetCursorPos writes the pointer's screen position into `at`.
    let found = unsafe { GetCursorPos(&mut at) };
    (found != 0).then(|| {
        [
            (f64::from(at.x - work.left) / scale) as f32,
            (f64::from(at.y - work.top) / scale) as f32,
        ]
    })
}

#[cfg(target_os = "windows")]
mod win {
    use std::{
        collections::HashSet,
        sync::{LazyLock, Mutex},
    };
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, POINT},
        Graphics::Gdi::{
            CombineRgn, CreatePolygonRgn, CreateRectRgn, DeleteObject, RGN_OR, WINDING,
        },
        System::Threading::GetCurrentProcessId,
        UI::{
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::{
                EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsWindow, WM_MOUSEWHEEL,
                WM_NCDESTROY,
            },
        },
    };

    const WHEEL_SUBCLASS_ID: usize = 0x4745_5748;

    // Track subclassed overlay HWNDs in Rust instead of calling `GetWindowSubclass`, which
    // comctl32.dll v5.82 does not export by name when Common Controls v6 is unavailable.
    static WATCHED_WHEEL_HWNDS: LazyLock<Mutex<HashSet<usize>>> =
        LazyLock::new(|| Mutex::new(HashSet::new()));

    pub fn is_alive(hwnd: HWND) -> bool {
        // SAFETY: IsWindow safely tests whether a window handle still refers to a live window.
        unsafe { IsWindow(hwnd) != 0 }
    }

    /// Rune's overlays drop the wheel: a turn over an overlay's window goes to `turn`, in points,
    /// up positive as Rune reads it.
    pub fn watch_wheel(hwnd: HWND, turn: impl Fn(f32) + 'static) {
        type Turn = Box<dyn Fn(f32)>;
        unsafe extern "system" fn each_turn(
            hwnd: HWND,
            message: u32,
            wparam: usize,
            lparam: isize,
            _: usize,
            handle: usize,
        ) -> isize {
            if message == WM_NCDESTROY {
                // SAFETY: remove subclass and free the handler when the hidden overlay HWND drops.
                let result = unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
                WATCHED_WHEEL_HWNDS
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&(hwnd as usize));
                // SAFETY: `handle` is the Box<Turn> leaked when the subclass was installed; this
                // is its last message, and the subclass is removed before the Box is freed.
                unsafe {
                    RemoveWindowSubclass(hwnd, Some(each_turn), WHEEL_SUBCLASS_ID);
                    drop(Box::from_raw(handle as *mut Turn));
                }
                return result;
            }
            if message == WM_MOUSEWHEEL {
                // A notch is 120, forward (away from the user) positive; Rune reads it as 40 points.
                let dy = ((wparam >> 16) as u16 as i16) as f32 / 120.0 * 40.0;
                // SAFETY: `handle` is alive until WM_NCDESTROY removes the subclass.
                let turn = unsafe { &*(handle as *const Turn) };
                turn(dy);
                return 0;
            }
            // SAFETY: the arguments are this subclass call's own.
            unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
        }
        let key = hwnd as usize;
        // Guard against re-subclassing an already-subclassed HWND, which would overwrite
        // `dwRefData` without firing WM_NCDESTROY and leak the previous `Box<Turn>`.
        if !WATCHED_WHEEL_HWNDS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key)
        {
            return;
        }
        let handle = Box::into_raw(Box::new(Box::new(turn) as Turn)) as usize;
        // SAFETY: `hwnd` is the overlay's live window; WM_NCDESTROY frees `handle`.
        if unsafe { SetWindowSubclass(hwnd, Some(each_turn), WHEEL_SUBCLASS_ID, handle) } == 0 {
            WATCHED_WHEEL_HWNDS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
            // SAFETY: subclass installation failed, so reclaim `handle` immediately.
            unsafe { drop(Box::from_raw(handle as *mut Turn)) };
        }
    }

    /// An overlay's window: this process's one titled as its spec names it.
    pub fn find(name: &str) -> Option<HWND> {
        unsafe extern "system" fn each(hwnd: HWND, found: LPARAM) -> i32 {
            // SAFETY: `found` is the pair `find` passed in, alive for the whole walk.
            let (name, found) = unsafe { &mut *(found as *mut (&str, Option<HWND>)) };
            let mut pid = 0;
            let mut title = [0u16; 32];
            // SAFETY: `hwnd` comes from EnumWindows and both outputs are valid for the calls.
            let (pid, len) = unsafe {
                GetWindowThreadProcessId(hwnd, &mut pid);
                (
                    pid,
                    GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32),
                )
            };
            // SAFETY: GetCurrentProcessId takes no arguments and cannot fail.
            if pid == unsafe { GetCurrentProcessId() }
                && String::from_utf16_lossy(&title[..len.max(0) as usize]) == *name
            {
                *found = Some(hwnd);
                return 0;
            }
            1
        }
        let mut found: (&str, Option<HWND>) = (name, None);
        // SAFETY: the callback only writes `found`, which outlives the call.
        unsafe { EnumWindows(Some(each), &mut found as *mut _ as LPARAM) };
        found.1
    }

    pub fn press_state() -> (u32, bool) {
        use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON,
        };
        static COUNT: AtomicU32 = AtomicU32::new(0);
        static WAS_DOWN: AtomicBool = AtomicBool::new(false);
        // Down now (the high bit), or pressed since the last ask (the low bit). Bumping a shared
        // monotonic counter on any edge lets multiple overlays observe the same click even after
        // the first caller clears GetAsyncKeyState's low bit.
        // Known limit: another app asking the same key can take the low bit first; a low-level
        // mouse hook if quick clicks still slip through.
        let mut down = false;
        let mut transitioned = false;
        // SAFETY: reads the keyboard state; no pointers.
        for key in [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON] {
            let state = unsafe { GetAsyncKeyState(i32::from(key)) } as u16;
            down |= state & 0x8000 != 0;
            transitioned |= state & 0x0001 != 0;
        }
        let rising = down && !WAS_DOWN.swap(down, Ordering::Relaxed);
        let count = if transitioned || rising {
            COUNT.fetch_add(1, Ordering::Relaxed).wrapping_add(1)
        } else {
            COUNT.load(Ordering::Relaxed)
        };
        (count, down)
    }

    /// Cuts the window to the slab's outline, and the grip's strip while it is out. Points
    /// become pixels at `scale`.
    pub fn cut(hwnd: HWND, outline: &[[f32; 2]], key: Option<[f32; 2]>, scale: f64) -> bool {
        let px = |v: f32| (f64::from(v) * scale).round() as i32;
        let points: Vec<POINT> = outline
            .iter()
            .map(|&[x, y]| POINT { x: px(x), y: px(y) })
            .collect();
        // SAFETY: the points live across the call; each region made here is either handed to
        // the window, which then owns it, or deleted.
        unsafe {
            let region = CreatePolygonRgn(points.as_ptr(), points.len() as i32, WINDING);
            if region.is_null() {
                return false;
            }
            if let Some([x, y]) = key {
                let (w, h) = (super::LEFT / 2.0, super::GRIP / 2.0);
                let strip = CreateRectRgn(px(x - w), px(y - h), px(x + w) + 1, px(y + h) + 1);
                if !strip.is_null() {
                    CombineRgn(region, region, strip, RGN_OR);
                    DeleteObject(strip);
                }
            }
            crate::desktop::windows_chrome::set_region(hwnd, region)
        }
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use super::Seg;
    use objc2::encode::{Encoding, RefEncode};
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use std::ffi::c_void;

    #[repr(C)]
    pub struct CGPath {
        _opaque: [u8; 0],
    }
    // SAFETY: CGPathRef is a pointer to the opaque `struct CGPath`.
    unsafe impl RefEncode for CGPath {
        const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("CGPath", &[]));
    }

    #[repr(C)]
    struct Rect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    }

    #[repr(C)]
    struct Point {
        x: f64,
        y: f64,
    }

    #[allow(clashing_extern_declarations)]
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGPathCreateMutable() -> *mut CGPath;
        fn CGPathMoveToPoint(path: *mut CGPath, m: *const c_void, x: f64, y: f64);
        fn CGPathAddLineToPoint(path: *mut CGPath, m: *const c_void, x: f64, y: f64);
        #[allow(clippy::too_many_arguments)]
        fn CGPathAddCurveToPoint(
            path: *mut CGPath,
            m: *const c_void,
            c1x: f64,
            c1y: f64,
            c2x: f64,
            c2y: f64,
            x: f64,
            y: f64,
        );
        fn CGPathCloseSubpath(path: *mut CGPath);
        fn CGPathRelease(path: *mut CGPath);
        fn CGMainDisplayID() -> u32;
        fn CGDisplayBounds(display: u32) -> Rect;
        fn CGEventCreate(source: *const c_void) -> *mut c_void;
        fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
        fn CGEventSourceCounterForEventType(state: i32, kind: u32) -> u32;
        fn CGEventGetLocation(event: *mut c_void) -> Point;
    }

    // anywhere/mac.rs declares some of these with its own types for the same C layout.
    #[allow(clashing_extern_declarations)]
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(object: *mut c_void);
    }

    /// Rune's overlays drop the wheel: a turn over the edge's window goes to `turn`, in points,
    /// up positive as Rune reads it. A mouse's lines are 40 points, as Rune counts them.
    pub fn watch_wheel(
        window: std::rc::Rc<std::cell::Cell<Option<(u64, u32)>>>,
        turn: impl Fn(f32) + 'static,
    ) {
        let block = block2::RcBlock::new(move |event: *mut AnyObject| -> *mut AnyObject {
            // SAFETY: AppKit hands the monitor a live scroll-wheel event.
            let (number, dy, precise): (isize, f64, Bool) = unsafe {
                (
                    msg_send![event, windowNumber],
                    msg_send![event, scrollingDeltaY],
                    msg_send![event, hasPreciseScrollingDeltas],
                )
            };
            if dy != 0.0 && window.get().is_some_and(|(_, n)| n as isize == number) {
                turn(dy as f32 * if precise.as_bool() { 1.0 } else { 40.0 });
            }
            event
        });
        // NSEventMaskScrollWheel. AppKit keeps the monitor for the app's life.
        let Some(events) = AnyClass::get(c"NSEvent") else {
            return;
        };
        // SAFETY: a class method taking a mask and a block that returns its event.
        let monitor: Option<objc2::rc::Retained<AnyObject>> = unsafe {
            msg_send![events, addLocalMonitorForEventsMatchingMask: 1u64 << 22, handler: &*block]
        };
        std::mem::forget(monitor);
    }

    /// The session's cumulative left, right and middle mouse-down count across all apps, and
    /// whether any button is currently held down.
    pub fn press_state() -> (u32, bool) {
        // The combined session state: every app's events, not just this one's.
        const COMBINED: i32 = 0;
        // Left, right and other mouse-down event types.
        const DOWNS: [u32; 3] = [1, 3, 25];
        // SAFETY: both read the session's event state; no pointers.
        unsafe {
            (
                DOWNS.iter().fold(0u32, |sum, &kind| {
                    sum.wrapping_add(CGEventSourceCounterForEventType(COMBINED, kind))
                }),
                (0..3).any(|button| CGEventSourceButtonState(COMBINED, button)),
            )
        }
    }

    /// The pointer from the main display's top-left, in points.
    pub fn pointer() -> Option<[f32; 2]> {
        // SAFETY: a fresh event carries the pointer's location; it is released after reading.
        unsafe {
            let event = CGEventCreate(std::ptr::null());
            if event.is_null() {
                return None;
            }
            let at = CGEventGetLocation(event);
            CFRelease(event);
            Some([at.x as f32, at.y as f32])
        }
    }

    pub fn screen_width() -> f32 {
        // SAFETY: reads the main display's bounds in points.
        unsafe { CGDisplayBounds(CGMainDisplayID()).w as f32 }
    }

    pub fn screen_height() -> f32 {
        // SAFETY: reads the main display's bounds in points.
        unsafe { CGDisplayBounds(CGMainDisplayID()).h as f32 }
    }

    /// Masks the view under Rune's frame that holds its system glass to the slab's outline
    /// where `geo` puts it. False while the window or that view isn't there yet.
    pub fn mask(window: u32, geo: super::Geo) -> bool {
        let [x, y, w, h] = geo.slab;
        let outline = super::outline(w, h);
        let (Some(app), Some(host), Some(shape)) = (
            AnyClass::get(c"NSApplication"),
            AnyClass::get(c"RuneMaterialHost"),
            AnyClass::get(c"CAShapeLayer"),
        ) else {
            return false;
        };
        // SAFETY: AppKit and Core Animation calls on the main thread, where overlays poll.
        unsafe {
            let app: *mut AnyObject = msg_send![app, sharedApplication];
            let window: *mut AnyObject = msg_send![app, windowWithWindowNumber: window as isize];
            let Some(window) = window.as_ref() else {
                return false;
            };
            let content: *mut AnyObject = msg_send![window, contentView];
            let Some(content) = content.as_ref() else {
                return false;
            };
            let views: *mut AnyObject = msg_send![content, subviews];
            let count: usize = msg_send![views, count];
            let Some(view) = (0..count)
                .map(|i| -> *mut AnyObject { msg_send![views, objectAtIndex: i] })
                .find(|&view| {
                    let kind: Bool = msg_send![view, isKindOfClass: host];
                    kind.as_bool()
                })
            else {
                return false;
            };
            let layer: *mut AnyObject = msg_send![view, layer];
            let Some(layer) = layer.as_ref() else {
                return false;
            };
            // The slab's points in the view, whose y runs up unless it is flipped.
            let flipped: Bool = msg_send![view, isFlipped];
            let at = |[px, py]: [f32; 2]| -> (f64, f64) {
                let down = y + py;
                (
                    f64::from(x + px),
                    f64::from(if flipped.as_bool() {
                        down
                    } else {
                        geo.size.1 - down
                    }),
                )
            };
            let path = CGPathCreateMutable();
            let null = std::ptr::null();
            let (sx, sy) = at([w, 0.0]);
            CGPathMoveToPoint(path, null, sx, sy);
            for seg in &outline {
                match *seg {
                    Seg::Line(p) => {
                        let (px, py) = at(p);
                        CGPathAddLineToPoint(path, null, px, py)
                    }
                    Seg::Curve(a, b, p) => {
                        let ((ax, ay), (bx, by), (px, py)) = (at(a), at(b), at(p));
                        CGPathAddCurveToPoint(path, null, ax, ay, bx, by, px, py)
                    }
                }
            }
            CGPathCloseSubpath(path);
            let mask: *mut AnyObject = msg_send![shape, layer];
            let _: () = msg_send![mask, setPath: path as *const CGPath];
            CGPathRelease(path);
            let _: () = msg_send![layer, setMask: mask];
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const CARD: f32 = crate::view::panels::usage::SHEET;
    use serde_json::json;

    fn board() -> Value {
        json!({
            "bars":[{"provider":"claude","left":78},{"provider":"codex","left":5},
                    {"provider":"antigravity","left":75}],
            "groups":[
                {"id":"claude","provider":"claude","color":"#D97757","name":"Claude","rows":[
                    {"label":"5 小时","left":84},{"label":"每周","left":91}]},
                {"id":"claude:Fable","provider":"claude","color":"#D97757","name":"Claude Fable",
                 "rows":[{"label":"每周","left":78},{"label":"每天","left":90}]},
                {"id":"codex","provider":"codex","color":"#10A37F","name":"Codex","rows":[
                    {"label":"5 小时","left":5},{"label":"每周","left":140}]},
                {"id":"antigravity:0","provider":"antigravity","color":"#4285F4",
                 "name":"Antigravity · Gemini","rows":[
                    {"label":"5 小时","left":75},{"label":"每周","left":87}]},
                {"id":"antigravity:1","provider":"antigravity","color":"#4285F4",
                 "name":"Antigravity · Claude / GPT","rows":[{"label":"5 小时","left":12}]},
                {"id":"codex:empty","provider":"codex","rows":[]},
                {"provider":"cursor","rows":[{"label":"每周","left":5}]}
            ]
        })
    }

    #[test]
    fn each_window_of_a_limit_is_a_ring_and_a_models_own_limit_one_more() {
        let rings = rings(&board());
        let shown: Vec<_> = rings
            .iter()
            .map(|r| (r.mark.as_str(), r.name.as_deref(), r.left))
            .collect();
        assert_eq!(
            shown,
            [
                ("claude", Some("5 小时"), 84),
                ("claude", Some("每周"), 91),
                // A model's limit follows its CLI's rings, at its lowest window.
                ("claude", Some("Fable"), 78),
                ("codex", Some("5 小时"), 5),
                ("codex", Some("每周"), 100),
                // Antigravity's own share of nothing: its pools' windows, Gemini's under
                // Gemini's mark.
                ("gemini", Some("5 小时"), 75),
                ("gemini", Some("每周"), 87),
                ("antigravity", Some("5 小时"), 12),
            ]
        );
        assert!(rings.iter().skip(5).all(|r| r.provider == "antigravity"));
        assert_eq!(rings[1].tip, "Claude 每周：剩 91%");
        assert_eq!(rings[2].tip, "Claude Fable 每周：剩 78%");
        assert_eq!(rings[5].tip, "Antigravity · Gemini 5 小时：剩 75%");
        assert_eq!(rings[0].color, "#D97757");
        assert!(super::rings(&json!({"empty":"还没读到限额"})).is_empty());
    }

    #[test]
    fn a_plan_without_a_five_hour_limit_has_no_five_hour_ring() {
        // The board carries only the windows a plan has (the server drops a pool's bucket that
        // is disabled or has no reset ahead), so a weekly-only plan is one ring.
        let board = json!({"groups":[
            {"id":"antigravity:0","provider":"antigravity","name":"Antigravity · Gemini",
             "rows":[{"label":"每周","left":64}]},
            {"id":"claude","provider":"claude","name":"Claude","rows":[{"label":"每周","left":30}]}
        ]});
        let shown: Vec<_> = rings(&board)
            .iter()
            .map(|r| (r.mark.clone(), r.name.clone().unwrap(), r.left))
            .collect();
        assert_eq!(
            shown,
            [
                ("gemini".to_owned(), "每周".to_owned(), 64),
                ("claude".to_owned(), "每周".to_owned(), 30)
            ]
        );
    }

    #[test]
    fn tray_and_edge_use_the_translated_window_labels_from_the_usage_board() {
        for (hours, weekly) in [("5 hours", "Weekly"), ("5 heures", "Chaque semaine")] {
            let board = json!({
                "bars": [{"provider": "claude", "left": 20, "tip": "Claude 5 小时: 20% left"}],
                "groups": [
                    {"id": "claude", "name": "Claude", "rows": [
                        {"label": weekly, "left": 90}, {"label": hours, "left": 20}]},
                    {"id": "claude:Fable", "name": "Claude Fable", "rows": [
                        {"label": weekly, "left": 40}]}
                ]
            });
            let rings = rings(&board);
            let names: Vec<_> = rings.iter().filter_map(|r| r.name.as_deref()).collect();
            assert_eq!(names, [weekly, hours, "Fable"]);
            assert!(rings[1].tip.contains(hours), "{}", rings[1].tip);
            assert_eq!(
                account_tip(&board, &board["bars"][0]).as_deref(),
                Some(rings[1].tip.as_str())
            );
            assert!(rings[2].tip.contains(weekly), "{}", rings[2].tip);
        }
    }

    #[test]
    fn the_switch_is_kept_on_this_computer() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("usage-edge");
        let (mut saved, mut on) = (None, false);
        remember(&file, &mut saved, &mut on);
        assert!(on, "nothing saved yet: on");
        on = false;
        remember(&file, &mut saved, &mut on);
        let (mut fresh, mut again) = (None, true);
        remember(&file, &mut fresh, &mut again);
        assert!(!again, "a restart reads the off back");
        on = true;
        remember(&file, &mut saved, &mut on);
        let (mut fresh, mut again) = (None, false);
        remember(&file, &mut fresh, &mut again);
        assert!(again, "and the on");
        // What an older version wrote for on: the file, empty.
        std::fs::write(&file, "").unwrap();
        let (mut fresh, mut again) = (None, false);
        remember(&file, &mut fresh, &mut again);
        assert!(again);
    }

    #[test]
    fn the_overlay_grows_one_ring_at_a_time() {
        let rings = rings(&board());
        assert_eq!(
            height(&rings[..2]) - height(&rings[..1]),
            RING + DROP + LINE + GAP + LINE
        );
        // Both ends curve the same way, so the outline reads the same from either end.
        let ends = |seg: &Seg| match *seg {
            Seg::Line(p) | Seg::Curve(_, _, p) => p,
        };
        let points: Vec<[f32; 2]> = outline(WIDTH, 300.0).iter().map(ends).collect();
        assert!(
            points
                .iter()
                .all(|p| points.contains(&[p[0], 300.0 - p[1]]))
        );
    }

    fn edge(app: &App<State>, at: f32) -> Edge {
        Edge::new(
            app.handle(),
            at,
            PathBuf::new(),
            #[cfg(target_os = "macos")]
            Rc::new(Cell::new(None)),
        )
    }

    #[test]
    fn the_folded_bar_drops_the_report_and_reduced_motion_skips_the_zoom() {
        let app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let mut e = edge(&app, 100.0);
        crate::fixtures::usage(&mut e.view);
        e.set_rings(rings(&board()), bottom_margin);
        let mut rt = rune::Runtime::new(e, view, (LEFT + CARD, 900.0), rune::Env::new(false, 1.0));
        rt.set_system_reduced_motion(true);
        rt.frame(0.0);
        assert!(rt.presented("usage-edge-page").is_none());
        for open in [true, false] {
            rt.update(|edge, tx| {
                edge.set_open(open);
                assert!(tick(edge, 0.0, tx));
                assert!(edge.from.is_none());
                assert_eq!(edge.grow, if open { 1.0 } else { 0.0 });
            });
            rt.frame(0.0);
            assert_eq!(rt.presented("usage-edge-page").is_some(), open);
            assert_eq!(rt.presented("usage-report").is_some(), open);
        }
    }

    #[test]
    fn the_usage_card_keeps_its_leading_edge_and_contents_on_reversal() {
        let app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let mut e = edge(&app, 100.0);
        crate::fixtures::usage(&mut e.view);
        e.view.usage.wide = false;
        e.open = true;
        e.grow = 0.5;
        e.set_rings(rings(&board()), bottom_margin);
        let mut rt = rune::Runtime::new(e, view, (LEFT + CARD, 900.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let (card, opacity) = rt.presented("usage-edge-card").unwrap();
        let (slab, _) = rt.presented("usage-edge").unwrap();
        assert_eq!(card[0], slab[0]);
        assert!(opacity > 0.0 && opacity < 1.0);
        rt.update(|edge, tx| {
            edge.hover = true;
            edge.set_open(false);
            edge.place(bottom_margin);
            tx.instant();
        });
        rt.frame(0.0);
        assert_eq!(rt.presented("usage-edge-card"), Some((card, opacity)));
        assert!(rt.presented("usage-report").is_some());
        assert!(rt.presented("usage-edge-zoom").is_none());
    }

    #[test]
    fn the_bar_grows_left_and_down_into_the_card_and_back() {
        let screen = |height: f32| Some(900.0 - height);
        let app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let mut edge = edge(&app, 200.0);
        // The narrow sheet, its card the width the bar grows into.
        edge.view.usage.wide = false;
        edge.set_rings(
            rings(&json!({"groups":[{"id":"claude","rows":[{"left":73}]}]})),
            screen,
        );
        edge.body = 300.0;
        let bar = height(&edge.rings);
        assert_eq!(
            edge.geo,
            Geo {
                top: 200.0,
                size: (LEFT + WIDTH, bar),
                slab: [LEFT, 0.0, WIDTH, bar]
            }
        );
        let card = 300.0 + 2.0 * (FILLET + INSET);
        edge.open = true;
        for (grow, slab) in [
            (0.0, [LEFT + CARD - WIDTH, 0.0, WIDTH, bar]),
            (1.0, [LEFT, 0.0, CARD, card]),
        ] {
            edge.grow = grow;
            edge.place(screen);
            assert_eq!(edge.geo.slab, slab, "grow {grow}");
            // The window holds the bar and the card alike, the zoom key hanging off its left.
            assert_eq!(edge.geo.size, (LEFT + CARD, card));
            assert_eq!(edge.geo.top, 200.0);
        }
        edge.grow = 0.5;
        edge.place(screen);
        let [x, _, w, h] = edge.geo.slab;
        assert!(w > WIDTH && w < CARD && h > bar && h < card);
        assert_eq!(x + w, LEFT + CARD, "held against the bezel");
        // Low on the screen, the card rises to stay on it while the bar keeps its place.
        edge.at = 800.0;
        edge.grow = 1.0;
        edge.place(screen);
        assert_eq!(edge.geo.top, 900.0 - card);
        assert_eq!(edge.geo.slab[1], 0.0);
        edge.grow = 0.0;
        edge.place(screen);
        // Both kept above the screen's foot, the bar sits that much lower in the window.
        assert_eq!(edge.geo.slab[1], card - bar);
        // Folded back and settled, the window is the bar again.
        edge.open = false;
        edge.place(screen);
        assert_eq!(edge.geo.size, (LEFT + WIDTH, bar));
    }

    #[test]
    fn the_card_fits_a_screen_narrower_than_the_wide_sheet() {
        let wide = crate::view::panels::usage::WIDE;
        assert_eq!(super::fit_card(wide, None), wide);
        assert_eq!(super::fit_card(wide, Some(2000.0)), wide);
        assert!(super::fit_card(wide, Some(800.0)) + super::LEFT <= 800.0);
    }

    #[test]
    fn the_card_is_as_wide_as_the_main_windows_usage_sheet() {
        let screen = |height: f32| Some(900.0 - height);
        let app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let mut edge = edge(&app, 200.0);
        edge.set_rings(
            rings(&json!({"groups":[{"id":"claude","rows":[{"left":73}]}]})),
            screen,
        );
        edge.body = 300.0;
        (edge.open, edge.grow) = (true, 1.0);
        for (wide, card) in [(false, CARD), (true, crate::view::panels::usage::WIDE)] {
            edge.view.usage.wide = wide;
            edge.place(screen);
            assert_eq!(edge.geo.slab[2], card, "wide {wide}");
            assert_eq!(edge.geo.size.0, LEFT + card);
        }
    }

    #[test]
    fn the_collapsed_bar_s_wheel_goes_round_the_online_computers() {
        let mut s = State::default();
        s.panel_cache.insert(
            "/computers".into(),
            serde_json::json!({"computers": [
                {"id": "here", "name": "This", "online": true},
                {"id": "mac-1", "name": "Studio", "online": true},
                {"id": "mac-2", "name": "Away", "online": false},
                {"id": "mac-3", "name": "Laptop", "online": true},
            ]}),
        );
        assert_eq!(s.edge_limits(), crate::model::USAGE_LIMITS);
        s.turn_edge_computer(1);
        assert_eq!(s.edge_limits(), "/usage/limits?computer=mac-1");
        s.turn_edge_computer(1);
        assert_eq!(s.usage_edge_computer.as_deref(), Some("mac-3"));
        s.turn_edge_computer(1);
        assert_eq!(s.usage_edge_computer, None);
        s.turn_edge_computer(-1);
        assert_eq!(s.usage_edge_computer.as_deref(), Some("mac-3"));
        assert!(s.actions.iter().any(|action| matches!(action,
            crate::model::Action::ReadPanel(path) if path == "/usage/limits?computer=mac-3")));
    }

    #[test]
    fn the_wheel_passes_over_a_computer_with_no_limits() {
        let mut s = State::default();
        s.panel_cache.insert(
            "/computers".into(),
            serde_json::json!({"computers": [
                {"id": "here", "name": "This", "online": true},
                {"id": "mac-1", "name": "Keys", "online": true},
                {"id": "mac-3", "name": "Laptop", "online": true},
            ]}),
        );
        s.turn_edge_computer(1);
        assert_eq!(s.usage_edge_computer.as_deref(), Some("mac-1"));
        s.panel_cache.insert(
            "/usage/limits?computer=mac-1".into(),
            serde_json::json!({"bars": [], "groups": []}),
        );
        // Sent back to the primary's, the next notch goes on to the one after.
        s.usage_edge_computer = None;
        s.actions.clear();
        s.turn_edge_computer(1);
        assert_eq!(s.usage_edge_computer.as_deref(), Some("mac-3"));
        // Passed over, but read again so it can come back.
        assert!(s.actions.iter().any(|action| matches!(action,
            crate::model::Action::ReadPanel(path) if path == "/usage/limits?computer=mac-1")));
        s.turn_edge_computer(-1);
        assert_eq!(s.usage_edge_computer, None);
    }

    #[test]
    fn a_wheel_turn_scrolls_the_open_card_within_its_page() {
        let app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let mut edge = edge(&app, 100.0);
        crate::fixtures::usage(&mut edge.view);
        edge.open = true;
        edge.grow = 1.0;
        let mut rt =
            rune::Runtime::new(edge, view, (LEFT + CARD, 900.0), rune::Env::new(false, 1.0));
        for _ in 0..4 {
            rt.frame(0.0);
        }
        rt.settle_all();
        rt.frame(0.0);
        let top = |rt: &rune::Runtime<Edge>| rt.presented("usage-edge-page").unwrap().0[1];
        let card = rt.presented("usage-edge-card").unwrap().0;
        let start = top(&rt);
        assert!(
            rt.presented("usage-edge-page").unwrap().0[3] > card[3],
            "the page overflows"
        );
        rt.update(|edge, tx| edge.wheel(-200.0, tx));
        rt.frame(0.0);
        assert_eq!(top(&rt), start - 200.0);
        // Past the end, it stops at the page's foot; back up, at its head.
        rt.update(|edge, tx| edge.wheel(-5000.0, tx));
        rt.frame(0.0);
        let page = rt.presented("usage-edge-page").unwrap().0;
        assert!((page[1] + page[3] - (card[1] + card[3])).abs() < 0.5);
        rt.update(|edge, tx| edge.wheel(5000.0, tx));
        rt.frame(0.0);
        assert_eq!(top(&rt), start);
    }

    #[test]
    fn the_windows_region_follows_the_slab_outline() {
        let geo = Geo {
            top: 0.0,
            size: (LEFT + WIDTH, 200.0),
            slab: [LEFT, 0.0, WIDTH, 200.0],
        };
        let points = polygon(geo);
        assert_eq!(points[0], [LEFT + WIDTH, 0.0]);
        assert!(points.iter().all(|&[x, y]| {
            (LEFT - 0.01..=LEFT + WIDTH + 0.01).contains(&x) && (-0.01..=200.01).contains(&y)
        }));
        // The rounded front reaches the slab's left edge, and each of the four curves is cut
        // into eight lines after the five straight ones.
        assert!(points.iter().any(|&[x, _]| (x - LEFT).abs() < 0.01));
        assert_eq!(points.len(), 1 + 5 + 4 * 8);
        // The grip sits in the strip the window keeps left of the slab, halfway down.
        assert_eq!(key_at(geo), [LEFT / 2.0, 100.0]);
    }

    #[test]
    fn a_press_off_the_open_card_folds_it() {
        let app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let mut edge = edge(&app, 200.0);
        edge.set_open(true);
        edge.hover = true;
        edge.outside(true);
        assert!(edge.open, "a press on the card keeps it");
        edge.hover = false;
        edge.outside(false);
        assert!(edge.open, "the pointer only leaving keeps it");
        edge.outside(true);
        assert!(!edge.open);
    }

    #[test]
    fn a_click_opens_the_card_but_a_double_click_does_not() {
        let app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let mut edge = edge(&app, 200.0);
        let ago = |d: Duration| Instant::now().checked_sub(d).unwrap();
        // A lone click: once the double-click time is out, the card starts to grow.
        edge.press();
        assert!(edge.pending.is_some() && !edge.open);
        edge.pending = Some(ago(SINGLE));
        assert!(edge.advance());
        assert!(edge.open && edge.pending.is_none());
        edge.from = Some((0.0, ago(GROW)));
        edge.advance();
        assert_eq!((edge.grow, edge.from), (1.0, None));
        // A click on the card does nothing; the key folds it.
        edge.press();
        assert!(edge.pending.is_none());
        edge.set_open(false);
        edge.from = Some((1.0, ago(GROW / 2)));
        edge.advance();
        assert!(edge.grow > 0.0 && edge.grow < 1.0);
        edge.from = Some((1.0, ago(GROW)));
        edge.advance();
        assert_eq!(edge.grow, 0.0);
        // A double-click, its second click told before or after the double: no card.
        for double_first in [false, true] {
            edge.doubled = None;
            edge.press();
            if double_first {
                edge.double();
                edge.press();
            } else {
                edge.press();
                edge.double();
            }
            assert!(edge.pending.is_none() && !edge.open, "{double_first}");
        }
    }

    #[test]
    fn the_card_takes_the_main_windows_look() {
        let main = State {
            glass_mode: "clay".into(),
            theme_mode: "dark".into(),
            ..Default::default()
        };
        let mut view = State::default();
        Look::of(&main).apply(&mut view);
        let k = crate::theme::with_system(&view, false);
        assert!(crate::theme::is_clay(&k));
        assert_eq!(view.theme_mode, "dark");
    }

    #[test]
    fn the_bar_stays_below_the_menu_bar() {
        assert_eq!(fit_with_limit(-50.0, Some(600.0)), TOP);
        assert_eq!(fit_with_limit(300.0, Some(600.0)), 300.0);
    }

    #[test]
    fn windows_bar_stops_at_the_work_area_with_a_top_or_bottom_taskbar() {
        let bar_height = 108.0;
        for (top, bottom, scale) in [(60, 1200, 1.5), (0, 1140, 1.5), (60, 1200, 100.0 / 96.0)] {
            let limit = windows_bottom_margin(top, bottom, scale, bar_height);
            let at = fit_with_limit(1200.0, Some(limit));
            let bottom_px = top
                + (f64::from(at) * scale).round() as i32
                + (f64::from(bar_height) * scale).round() as i32;
            assert_eq!(
                bottom_px, bottom,
                "work area {top}..{bottom}, scale {scale}"
            );
        }
    }

    #[test]
    fn a_fable_ring_keeps_a_bottom_aligned_bar_in_the_windows_work_area() {
        let limit = |height| Some(windows_bottom_margin(60, 1200, 1.5, height));
        let mut board = json!({"groups":[{"id":"claude","rows":[{"left":73}]}]});
        let app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let mut edge = edge(&app, 800.0);
        let initial_height = height(&edge.rings);
        edge.set_rings(rings(&board), limit);
        assert_eq!(height(&edge.rings), initial_height);
        let at = edge.at;
        // Within the physical pixel the height rounds to at this scale.
        let foot = |edge: &Edge| edge.at + height(&edge.rings);
        assert!((foot(&edge) - 760.0).abs() < 1.0 / 1.5, "{}", foot(&edge));

        let groups = board["groups"].as_array_mut().unwrap();
        groups.push(json!({"id":"claude:Fable","rows":[{"left":42}]}));
        edge.set_rings(rings(&board), limit);
        assert_eq!(edge.rings.len(), 2);
        assert!(edge.at < at);
        assert!((foot(&edge) - 760.0).abs() < 1.0 / 1.5, "{}", foot(&edge));
    }

    #[test]
    fn a_screen_too_short_for_every_ring_drops_their_names_and_then_the_last_rings() {
        let rows: Vec<Value> = (0..8)
            .map(|at| json!({"label": format!("窗口 {at}"), "left": 50}))
            .collect();
        let board = json!({"groups":[{"id":"claude","name":"Claude","rows":rows}]});
        let app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let foot = |edge: &Edge| edge.at + height(&edge.rings);

        // Named, the eight stand 744pt tall: more than a 768pt work area has under the margin.
        let mut edge = edge(&app, 100.0);
        assert!(height(&rings(&board)) > 768.0 - TOP);
        edge.set_rings(rings(&board), |height| {
            Some(windows_bottom_margin(0, 768, 1.0, height))
        });
        assert_eq!(edge.rings.len(), 8);
        assert!(edge.rings.iter().all(|ring| ring.name.is_none()));
        assert!(
            edge.rings[0].tip.contains("窗口 0"),
            "{}",
            edge.rings[0].tip
        );
        assert!(edge.at >= TOP && foot(&edge) <= 768.0, "{}", foot(&edge));

        // Shorter still, the bar keeps as many as fit and stays on the screen.
        edge.set_rings(rings(&board), |height| {
            Some(windows_bottom_margin(0, 400, 1.0, height))
        });
        assert_eq!(edge.rings.len(), 4);
        assert!(edge.at >= TOP && foot(&edge) <= 400.0, "{}", foot(&edge));

        // With room, the names are back.
        edge.set_rings(rings(&board), |_| None);
        assert!(edge.rings.len() == 8 && edge.rings.iter().all(|ring| ring.name.is_some()));
    }

    #[test]
    fn the_last_rings_name_sits_clear_of_the_bars_rounded_end() {
        let app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let mut edge = edge(&app, 100.0);
        edge.set_rings(rings(&board()), |_| None);
        let bar = height(&edge.rings);
        let mut rt =
            rune::Runtime::new(edge, view, (LEFT + WIDTH, bar), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        // The bar's words, not the folded card's.
        let words: Vec<[f32; 4]> = rt
            .elements()
            .iter()
            .filter(|el| el.text.is_some() && el.path.contains("/usage-edge/#0/"))
            .map(|el| el.rect)
            .collect();
        assert_eq!(
            words.len(),
            16,
            "a share and a name under each of eight rings"
        );
        let foot = words.iter().map(|r| r[1] + r[3]).fold(0.0, f32::max);
        // At least FOOT above where the slab ends: with a line counted short, every ring pushed
        // the last name further into the rounded end, which cut it off.
        assert!(
            foot <= bar - FILLET - FOOT + 0.5 && foot >= bar - FILLET - FOOT - 8.0,
            "foot={foot}, limit={}",
            bar - FILLET - FOOT
        );
        assert!(
            words
                .iter()
                .all(|r| r[0] >= LEFT && r[0] + r[2] <= LEFT + WIDTH)
        );
    }

    #[test]
    fn press_watch_shares_outside_clicks_between_overlays() {
        let mut usage = PressWatch::default();
        let mut island = PressWatch::default();
        // First look only baselines the counter so the opening click itself is ignored.
        assert!(!usage.check_with((10, true)));
        assert!(!island.check_with((10, true)));
        assert!(!usage.check_with((10, false)));
        assert!(!island.check_with((10, false)));
        // A quick outside click between ticks bumps the counter while `down` is already false;
        // both overlays independently observe it.
        assert!(usage.check_with((11, false)));
        assert!(island.check_with((11, false)));
        // No repeat on the next poll until another click happens.
        assert!(!usage.check_with((11, false)));
        assert!(!island.check_with((11, false)));
        // After reset, the next look baselines again.
        island.reset();
        assert!(!island.check_with((12, false)));
        assert!(usage.check_with((12, false)));
    }

    fn is_ident_byte(b: u8) -> bool {
        b.is_ascii_alphanumeric() || b == b'_'
    }

    /// If `source[i..]` starts a Rust string, raw string, or char literal, return the byte index
    /// immediately past its closing delimiter. Lifetimes (`'a`) and raw identifiers (`r#type`)
    /// return `None`.
    fn skip_string_or_char(source: &str, i: usize) -> Option<usize> {
        let bytes = source.as_bytes();
        if bytes[i] == b'r' {
            let valid_prefix = i == 0
                || !is_ident_byte(bytes[i - 1])
                || (matches!(bytes[i - 1], b'b' | b'c')
                    && (i == 1 || !is_ident_byte(bytes[i - 2])));
            if valid_prefix {
                let mut j = i + 1;
                while j < bytes.len() && bytes[j] == b'#' {
                    j += 1;
                }
                let hashes = j - (i + 1);
                if j < bytes.len() && bytes[j] == b'"' {
                    j += 1;
                    while j < bytes.len() {
                        if bytes[j] == b'"'
                            && j + 1 + hashes <= bytes.len()
                            && bytes[j + 1..j + 1 + hashes].iter().all(|&b| b == b'#')
                        {
                            return Some(j + 1 + hashes);
                        }
                        j += 1;
                    }
                    return Some(bytes.len());
                }
            }
            return None;
        }
        if bytes[i] == b'"' {
            let mut j = i + 1;
            while j < bytes.len() {
                if bytes[j] == b'\\' {
                    j = (j + 2).min(bytes.len());
                } else if bytes[j] == b'"' {
                    return Some(j + 1);
                } else {
                    j += 1;
                }
            }
            return Some(bytes.len());
        }
        if bytes[i] == b'\'' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                let mut j = i + 2;
                if j < bytes.len() {
                    j += 1;
                }
                while j < bytes.len() {
                    if bytes[j] == b'\'' {
                        return Some(j + 1);
                    }
                    if bytes[j] == b'\n' {
                        break;
                    }
                    j += 1;
                }
            } else if i + 1 < bytes.len()
                && bytes[i + 1] != b'\''
                && bytes[i + 1] != b'\n'
                && let Some(ch) = source[i + 1..].chars().next()
            {
                let close = i + 1 + ch.len_utf8();
                if close < bytes.len() && bytes[close] == b'\'' {
                    return Some(close + 1);
                }
            }
        }
        None
    }

    /// Strip `//` and `/* ... */` comments (while preserving string, raw string, and char
    /// literals) so explanatory comments never trip source bans.
    fn strip_rust_comments(source: &str) -> String {
        let bytes = source.as_bytes();
        let mut out = String::with_capacity(source.len());
        let mut i = 0;
        let mut block_depth = 0usize;
        while i < bytes.len() {
            if block_depth > 0 {
                if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    block_depth += 1;
                    i += 2;
                } else if i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    block_depth -= 1;
                    i += 2;
                } else {
                    if bytes[i] == b'\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
                continue;
            }
            if let Some(end) = skip_string_or_char(source, i) {
                out.push_str(&source[i..end]);
                i = end;
                continue;
            }
            if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                block_depth = 1;
                i += 2;
                continue;
            }
            let ch = source[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
        out
    }

    /// Advance past the single item, statement, block, field, or variant annotated by
    /// `#[cfg(test)]`. Expects comments to already be stripped from `source`.
    fn skip_cfg_test_item(source: &str, mut i: usize) -> usize {
        let bytes = source.as_bytes();
        // Skip whitespace and stacked outer attributes (`#[...]`) attached to the same item.
        loop {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i + 1 < bytes.len() && bytes[i] == b'#' && bytes[i + 1] == b'[' {
                i += 2;
                let mut depth = 1usize;
                while i < bytes.len() && depth > 0 {
                    if let Some(end) = skip_string_or_char(source, i) {
                        i = end;
                        continue;
                    }
                    match bytes[i] {
                        b'[' => {
                            depth += 1;
                            i += 1;
                        }
                        b']' => {
                            depth -= 1;
                            i += 1;
                        }
                        _ => {
                            let ch = source[i..].chars().next().unwrap();
                            i += ch.len_utf8();
                        }
                    }
                }
            } else {
                break;
            }
        }

        // Peek past optional `pub` / `pub(...)` visibility to distinguish items/blocks (which end
        // at `;` or a balanced `{ ... }`) from struct fields, enum variants, or match arms.
        let mut peek = i;
        if source[peek..].starts_with("pub")
            && bytes.get(peek + 3).is_none_or(|&b| !is_ident_byte(b))
        {
            peek += 3;
            while peek < bytes.len() && bytes[peek].is_ascii_whitespace() {
                peek += 1;
            }
            if peek < bytes.len() && bytes[peek] == b'(' {
                let mut depth = 1usize;
                peek += 1;
                while peek < bytes.len() && depth > 0 {
                    match bytes[peek] {
                        b'(' => depth += 1,
                        b')' => depth -= 1,
                        _ => {}
                    }
                    peek += 1;
                }
                while peek < bytes.len() && bytes[peek].is_ascii_whitespace() {
                    peek += 1;
                }
            }
        }
        let word_end = source[peek..]
            .find(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
            .map_or(bytes.len(), |off| peek + off);
        let first_word = &source[peek..word_end];
        let is_item_or_block = bytes.get(peek) == Some(&b'{')
            || matches!(
                first_word,
                "mod"
                    | "fn"
                    | "async"
                    | "unsafe"
                    | "const"
                    | "static"
                    | "impl"
                    | "struct"
                    | "enum"
                    | "trait"
                    | "type"
                    | "use"
                    | "extern"
                    | "macro_rules"
            );

        let mut brace_depth = 0usize;
        let mut paren_depth = 0usize;
        let mut bracket_depth = 0usize;
        let mut angle_depth = 0usize;
        while i < bytes.len() {
            if let Some(end) = skip_string_or_char(source, i) {
                i = end;
                continue;
            }
            if i + 1 < bytes.len() && bytes[i] == b'=' && bytes[i + 1] == b'>' {
                angle_depth = 0;
                i += 2;
                continue;
            }
            if i + 1 < bytes.len() && bytes[i] == b'-' && bytes[i + 1] == b'>' {
                i += 2;
                continue;
            }
            match bytes[i] {
                b'{' => {
                    brace_depth += 1;
                    i += 1;
                }
                b'}' => {
                    if brace_depth == 0 {
                        return i;
                    }
                    brace_depth -= 1;
                    i += 1;
                    if brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 {
                        return i;
                    }
                }
                b'(' => {
                    paren_depth += 1;
                    i += 1;
                }
                b')' => {
                    paren_depth = paren_depth.saturating_sub(1);
                    i += 1;
                }
                b'[' => {
                    bracket_depth += 1;
                    i += 1;
                }
                b']' => {
                    bracket_depth = bracket_depth.saturating_sub(1);
                    i += 1;
                }
                b'<' if !is_item_or_block
                    && i > 0
                    && (is_ident_byte(bytes[i - 1]) || bytes[i - 1] == b':') =>
                {
                    angle_depth += 1;
                    i += 1;
                }
                b'>' if !is_item_or_block => {
                    angle_depth = angle_depth.saturating_sub(1);
                    i += 1;
                }
                b';' if brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 => {
                    return i + 1;
                }
                b',' if !is_item_or_block
                    && brace_depth == 0
                    && paren_depth == 0
                    && bracket_depth == 0
                    && angle_depth == 0 =>
                {
                    return i + 1;
                }
                _ => {
                    let ch = source[i..].chars().next().unwrap();
                    i += ch.len_utf8();
                }
            }
        }
        bytes.len()
    }

    /// Remove only the items/statements annotated with `#[cfg(test)]` without truncating
    /// production code that follows early test helpers. Expects comments to be stripped first.
    fn strip_cfg_test_items(source: &str) -> String {
        let bytes = source.as_bytes();
        let mut out = String::with_capacity(source.len());
        let mut i = 0;
        while i < bytes.len() {
            if let Some(end) = skip_string_or_char(source, i) {
                out.push_str(&source[i..end]);
                i = end;
                continue;
            }
            if source[i..].starts_with("#[cfg(test)]") {
                i = skip_cfg_test_item(source, i + "#[cfg(test)]".len());
                continue;
            }
            let ch = source[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
        out
    }

    fn is_test_source_path(rel: &std::path::Path) -> bool {
        let file_is_test = rel
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name == "tests.rs" || name.ends_with("_tests.rs"));
        let dir_is_test = rel
            .parent()
            .is_some_and(|parent| parent.components().any(|c| c.as_os_str() == "tests"));
        file_is_test || dir_is_test
    }

    #[test]
    fn windows_builds_ban_get_window_subclass_and_embed_common_controls_v6_manifest() {
        fn collect_rs(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).expect("read src dir") {
                let path = entry.expect("dir entry").path();
                if path.is_dir() {
                    collect_rs(&path, out);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    out.push(path);
                }
            }
        }

        let forbidden = concat!("GetWindow", "Subclass");
        // Verify the source scanner does not drop production code after string literals containing
        // comment tokens or after early `#[cfg(test)]` helper items.
        let sample = format!(
            "#[cfg(test)]\npub(crate) static LOCK: () = ();\n\
             fn keep() {{ let _ = \"/*\"; let _ = r#\"//\"#; {forbidden}(); }}\n\
             #[cfg(test)]\nmod tests {{ fn ignored() {{ let _ = \"{forbidden}\"; }} }}\n"
        );
        let sample_scanned = strip_cfg_test_items(&strip_rust_comments(&sample));
        assert!(
            sample_scanned.contains(forbidden),
            "scanner must retain production code after early #[cfg(test)] items and string literals"
        );
        assert!(
            !sample_scanned.contains("ignored"),
            "scanner must strip #[cfg(test)] mod tests blocks"
        );
        assert!(!is_test_source_path(std::path::Path::new("desktop.rs")));
        assert!(!is_test_source_path(std::path::Path::new(
            "desktop/edge.rs"
        )));
        assert!(is_test_source_path(std::path::Path::new(
            "presentation/tests.rs"
        )));
        assert!(is_test_source_path(std::path::Path::new("scale_tests.rs")));
        assert!(is_test_source_path(std::path::Path::new("tests/helper.rs")));

        let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let src_dir = manifest_dir.join("src");
        let mut files = Vec::new();
        collect_rs(&src_dir, &mut files);
        assert!(
            files.len() >= 50,
            "expected to scan full client-rune/src tree, found only {} files",
            files.len()
        );

        let mut scanned = 0usize;
        let mut scanned_desktop = false;
        let mut scanned_edge = false;
        for path in &files {
            let rel = path.strip_prefix(&src_dir).expect("source path under src");
            if is_test_source_path(rel) {
                continue;
            }
            scanned += 1;
            let raw = std::fs::read_to_string(path).expect("read rust source");
            let stripped = strip_cfg_test_items(&strip_rust_comments(&raw));
            if rel == std::path::Path::new("desktop.rs") {
                scanned_desktop = true;
                assert!(
                    stripped.len() > raw.len() / 2,
                    "desktop.rs must not be truncated at its early #[cfg(test)] static"
                );
            } else if rel == std::path::Path::new("desktop").join("edge.rs") {
                scanned_edge = true;
            }
            assert!(
                !stripped.contains(forbidden),
                "Windows comctl32 v5.82 crash hazard: {} references {forbidden}",
                rel.display()
            );
        }
        assert!(
            scanned > 0,
            "expected to scan production Rust sources, scanned 0 files"
        );
        assert!(scanned_desktop, "expected to scan desktop.rs");
        assert!(scanned_edge, "expected to scan desktop/edge.rs");

        let build_rs = std::fs::read_to_string(manifest_dir.join("build.rs"))
            .expect("read client-rune/build.rs");
        assert!(
            build_rs.contains(r#"1 24 "genmubot.manifest""#),
            "build.rs must embed RT_MANIFEST (1 24)"
        );
        assert!(
            build_rs.contains("Microsoft.Windows.Common-Controls"),
            "build.rs manifest must bind Microsoft.Windows.Common-Controls"
        );
        assert!(
            build_rs.contains(r#"version="6.0.0.0""#),
            "build.rs manifest must request Common Controls v6.0.0.0"
        );
        assert!(
            build_rs.contains(r#"level="asInvoker""#),
            "build.rs manifest must set requestedExecutionLevel asInvoker"
        );
    }

    mod geometry_properties {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn edge_quota_bar_fits_windows_work_area_and_never_overflows_screen_height(
                top in 0i32..=120,
                work_h in 240i32..=2160,
                scale_pct in 100u32..=300,
                saved_at in -100.0f32..=2500.0,
                ring_count in 1usize..=12,
            ) {
                let bottom = top + work_h;
                let scale = f64::from(scale_pct) / 100.0;
                let all_rings: Vec<Ring> = (0..ring_count)
                    .map(|idx| Ring {
                        key: format!("claude#窗口 {idx}"),
                        provider: "claude".into(),
                        display_label: format!("窗口 {idx}"),
                        mark: "claude".into(),
                        name: Some(format!("窗口 {idx}")),
                        color: "#D97757".into(),
                        left: 50,
                        tip: format!("Claude 窗口 {idx}：剩 50%"),
                    })
                    .collect();

                // Bar height is strictly monotonic in ring count and reserves FILLET + FOOT below
                // the last ring's name so the rounded bar end never clips it.
                let full_h = height(&all_rings);
                let expected_content =
                    PAD + ring_count as f32 * (RING + DROP + LINE) + (ring_count - 1) as f32 * GAP + ring_count as f32 * LINE;
                prop_assert!(
                    ((full_h - FILLET * 2.0 - FOOT) - expected_content).abs() < 1e-3,
                    "full_h={full_h}, expected_content={expected_content}"
                );
                if ring_count > 1 {
                    prop_assert!(full_h > height(&all_rings[..ring_count - 1]));
                }

                let room = windows_bottom_margin(top, bottom, scale, 0.0) - TOP;
                let shown = fitted(all_rings.clone(), room);
                let bar_h = height(&shown);
                let limit = windows_bottom_margin(top, bottom, scale, bar_h);
                let at = fit_with_limit(saved_at, Some(limit));

                prop_assert!(!shown.is_empty() && shown.len() <= ring_count);
                prop_assert!(at >= TOP);

                let bare_one = height(&[Ring { name: None, ..all_rings[0].clone() }]);
                if room >= bare_one {
                    prop_assert!(
                        bar_h <= room,
                        "visible rings overflow screen room: bar_h={bar_h} > room={room} (shown={})",
                        shown.len()
                    );
                    if full_h <= room {
                        prop_assert_eq!(shown.len(), ring_count);
                        prop_assert!(shown.iter().all(|r| r.name.is_some()));
                    } else {
                        // Names are dropped before any ring is omitted.
                        prop_assert!(shown.iter().all(|r| r.name.is_none()));
                    }
                    // When the work area can hold TOP + bar_h in physical pixels, the placed bar
                    // stays inside the Windows work area (margin above taskbar >= 0).
                    let top_px = (f64::from(TOP) * scale).round() as i32;
                    let bar_px = (f64::from(bar_h) * scale).round() as i32;
                    if top + top_px + bar_px <= bottom {
                        let at_px = (f64::from(at) * scale).round() as i32;
                        prop_assert!(
                            top + at_px + bar_px <= bottom,
                            "bar overflowed Windows work area: top={top} at_px={at_px} bar_px={bar_px} bottom={bottom} scale={scale} limit={limit}"
                        );
                    }
                }
            }
        }
    }
}
