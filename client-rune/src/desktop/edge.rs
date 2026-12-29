//! The usage bar hugs the right screen edge and shows each CLI's lowest remaining quota.
//! Only Flow on macOS uses system glass. As the slab widens, rings travel directly to their
//! provider's row and the limits unfold in place. Drag vertically to reposition or inward to
//! detach. Click for the report or double-click for the app.
use crate::model::{State, USAGE_STORAGE};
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
const GAP: f32 = 14.0;
/// From a ring down to its share.
const DROP: f32 = 4.0;
/// A line of the bar's 12-point words: a ring's share, and the name under it.
const LINE: f32 = 17.0;
const WIDTH: f32 = RING + 2.0 * PAD;
const LABEL_WIDTH: f32 = WIDTH - 8.0;
const CORNER: f32 = crate::theme::radius::XL;
/// The concave curves at both ends where the bar flows into the screen's edge.
const FILLET: f32 = crate::theme::radius::LG;
/// The minimum margin from Rune's top placement origin.
const TOP: f32 = 40.0;
const FADE: Duration = Duration::from_millis(250);
/// The page sits this far in from the curves at the card's ends.
const INSET: f32 = 14.0;
/// The most of the page the card shows at once; the rest scrolls.
const PAGE: f32 = 640.0;
/// The window reaches this far past the slab's inner edge.
const LEFT: f32 = 11.0;
/// While the card is open, how often a press outside it is looked for.
const OUTSIDE: Duration = Duration::from_millis(50);
/// Travel between the strip or preview and the full report.
const GROW: Duration = Duration::from_millis(540);
/// A click waits this long for a second one: a double-click opens Genmubot, not the card.
const SINGLE: Duration = Duration::from_millis(250);
/// A wheel turn this long over the collapsed bar moves it to the next computer's limits.
const NOTCH: f32 = 40.0;
const DETACH: f32 = 28.0;
/// The pointer rests on the bar this long before the card opens: passing along the screen's
/// edge, to a scroll bar there, must not open it.
const DWELL: Duration = Duration::from_millis(300);
/// The card a resting pointer opens is as wide as its tables need, between these; and its
/// inset from the slab's sides and end curves.
const CARD_PAD: f32 = 16.0;
const REPORT: f32 = crate::view::panels::usage::SHEET;
const CARD: f32 = REPORT - 2.0 * CARD_PAD;
const CARD_MIN: f32 = REPORT / 2.0;
/// In the card: a CLI's tile and name; from them down to its table; in the table, the band
/// naming its columns, a row under its line, a cell's side padding and the gap between CLIs.
const HEAD: f32 = 28.0;
const HEAD_GAP: f32 = 8.0;
const NAMES: f32 = 26.0;
const ROW: f32 = 28.0;
const CELL_LINES: usize = 3;
const CELL: f32 = 10.0;
/// Space below the resting pointer, inside the curved end.
const KEEP: f32 = 20.0;
/// Run the width and the rings together, leaving time for the rows to settle.
const OPEN: Duration = Duration::from_millis(940);
const CLOSE: Duration = Duration::from_millis(540);
const WIDEN: (f32, f32) = (0.0, 0.76);
const TRAVEL: (f32, f32) = (0.08, 0.79);
const UNFOLD: (f32, f32) = (0.48, 1.0);
/// Keep the same native surface while the card is out. A queued resize can
/// otherwise move the mask out of the still-narrow window under a resting pointer.
const STRIP_WINDOW: f32 = LEFT + CARD;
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
    title: String,
    /// The mark inside the ring: the CLI's, or Gemini's for Antigravity's Gemini pool.
    pub(crate) mark: String,
    /// Named under the share: the window ("5 hours", "Weekly"), or a model with its own limit,
    /// such as Claude Fable.
    name: Option<String>,
    pub(crate) color: String,
    pub(crate) left: u8,
    pub(crate) tip: String,
    pub(crate) reset: String,
    row_height: f32,
}

pub(crate) struct Edge {
    /// One minimum per CLI on the strip, every enabled window in the preview.
    rings: Vec<Ring>,
    limits: Vec<Ring>,
    main: AppHandle<State>,
    handle: Option<rune::OverlayHandle<Edge>>,
    /// Points from Rune's top placement origin.
    at: f32,
    /// Top and height of the resting strip, including while the report is open.
    position: Rc<Cell<Option<[f32; 2]>>>,
    axis: Option<Axis>,
    /// Letting go after a drag must not open the page.
    dragged: bool,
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
    /// The window as last cut: the window identity and the slab.
    shaped: Option<(u64, Geo)>,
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
    preview_scroll: Rc<Cell<[f32; 2]>>,
    /// Whether the card is wanted, and how far it has grown: 0 the bar, 1 the card.
    open: bool,
    grow: f32,
    /// Where `grow` set off from, and when.
    from: Option<(f32, Instant)>,
    /// A click waiting to see whether a second makes it a double-click, and the last double.
    pending: Option<Instant>,
    doubled: Option<Instant>,
    geo: Geo,
    /// Whether the pointer is over the bar or card: a press elsewhere folds the card.
    hover: bool,
    /// How far the card under a resting pointer has opened, 0 to 1, and where it is going.
    reveal: f32,
    slide: Option<(f32, f32, Instant)>,
    /// How far down the bar the pointer last moved, and where it was when the card set off: the
    /// card tightens around that.
    pointed: f32,
    rested: f32,
    /// Measure the preview and its shared columns when limits change, never on animation frames.
    fit: f32,
    columns: [f32; 3],
    room: f32,
    /// Watches for mouse presses anywhere on screen without stealing them from other overlays.
    press_watch: PressWatch,
    /// Whose limits the rings are (work computers), None for the primary's; when the wheel last
    /// moved them, which names it for [`NAMED`]; and the turn not yet a notch.
    computer: Option<String>,
    primary_name: String,
    named: Option<Instant>,
    turned: f32,
}

/// What the edge shows of the main window's state: the rings, and while the card is open the
/// usage page's data.
/// The main window's look, so the card is drawn as its usage sheet is.
pub(super) type Look = crate::theme::ThemeFingerprint;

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
    today_open: bool,
    wide: bool,
    export_busy: bool,
    notice: Option<String>,
    storage: Option<StoragePage>,
    boot: Value,
    bots: Vec<Value>,
    computer: Option<String>,
    primary_name: String,
}

/// An open storage page with no report yet is loading, not an empty disk.
#[derive(Clone, PartialEq)]
struct StoragePage {
    report: Option<Value>,
    error: Option<String>,
}

fn storage_page(state: &State) -> Option<StoragePage> {
    (state.usage.edge && state.usage.storage && crate::view::panels::usage::storage_shown(state))
        .then(|| StoragePage {
            report: state.panel_cache.get(USAGE_STORAGE).cloned(),
            error: state.usage.storage_error.clone(),
        })
}

fn apply_storage(view: &mut State, page: Option<StoragePage>) {
    view.usage.storage = page.is_some();
    view.panel_cache.remove(USAGE_STORAGE);
    view.usage.storage_error = page.and_then(|page| {
        if let Some(report) = page.report {
            view.panel_cache.insert(USAGE_STORAGE.into(), report);
        }
        page.error
    });
}

pub(crate) struct Bar {
    handle: rune::OverlayHandle<Edge>,
    last: Option<Shown>,
    position: Rc<Cell<Option<[f32; 2]>>>,
    /// The setting lives on this computer only: a screen's edge is no other device's business,
    /// and a synced key would break older clients that refuse keys they don't know.
    file: PathBuf,
    saved: Option<bool>,
}

/// One window of a limit: what is left of it, and what the ring says of it under the pointer.
fn window(row: &Value, name: &str) -> Option<(u8, String, String)> {
    let left = row["left"].as_i64()?.clamp(0, 100) as u8;
    let label = row["label"].as_str().unwrap_or_default().trim();
    let tip = if label.is_empty() {
        format!(
            "{name}\u{2003}{}",
            genmubot_client_core::i18n::t("剩 {0}%", &[&left.to_string()])
        )
    } else {
        genmubot_client_core::i18n::t_server(&format!("{name} {label}：剩 {left}%"))
    };
    let reset = row["reset"].as_str().unwrap_or_default().to_owned();
    Some((left, tip, reset))
}

fn limiting_window(group: &Value, name: &str) -> Option<(u8, String, String)> {
    let rows = group["rows"].as_array()?.iter();
    rows.filter_map(|row| window(row, name))
        .min_by_key(|(left, ..)| *left)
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
        .map(|(_, tip, _)| tip)
        .or_else(|| bar["tip"].as_str().map(str::to_owned))
}

/// A window's length, read back from its label where that is all there is: older servers send
/// nothing else, and up to 1.0 a hidden ring was saved by it. A bare number is a length already.
fn window_minutes(label: &str) -> Option<i64> {
    let digits = label.bytes().take_while(u8::is_ascii_digit).count();
    if let Ok(number) = label[..digits].parse::<i64>() {
        return Some(if digits == label.len() {
            number
        } else {
            number.saturating_mul(60)
        });
    }
    [("每周", 10_080), ("每天", 1_440)]
        .into_iter()
        .find(|(words, _)| label == genmubot_client_core::i18n::t_server(words))
        .map(|(_, minutes)| minutes)
}

/// The key `rings` gives a ring that was hidden as `entry`.
pub(crate) fn saved_key(entry: &str) -> String {
    entry
        .split_once('#')
        .and_then(|(id, label)| Some(format!("{id}#{}", window_minutes(label)?)))
        .unwrap_or_else(|| entry.to_owned())
}

/// The rings from the usage board's `groups`, a CLI's together: one for each window of its
/// account-wide limit (5 hours, Weekly) and of each Antigravity pool, named by the window, and one
/// for each model's own limit (ids like `claude:Fable`) at its lowest window, named by the model.
pub(crate) fn rings(board: &Value) -> Vec<Ring> {
    visible_rings(board, &[])
}

/// Settings treat a model as a single choice, even if the preview lists several windows for it.
fn quota_rows(board: &Value, hidden: &[String], expand_models: bool) -> Vec<Ring> {
    let mut rings: Vec<Ring> = Vec::new();
    for group in board["groups"].as_array().into_iter().flatten() {
        let Some(id) = group["id"].as_str() else {
            continue;
        };
        let (provider, model) = id.split_once(':').unwrap_or((id, ""));
        if hidden.iter().any(|entry| entry == provider) {
            continue;
        }
        let title = group["name"].as_str().unwrap_or(id);
        // Antigravity's group key is an internal ID; its name says whose models the pool is.
        let pool = title.strip_prefix("Antigravity · ");
        let ring = |key: String,
                    display_label: String,
                    name: Option<String>,
                    (left, tip, reset): (u8, String, String)| {
            Ring {
                key,
                provider: provider.to_owned(),
                display_label,
                title: title.to_owned(),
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
                reset,
                row_height: ROW,
            }
        };
        let model_limit = !model.is_empty() && provider != "antigravity";
        let found: Vec<Ring> = if !model_limit || expand_models {
            let rows = group["rows"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            let row_count = rows.len();
            let detail = if model_limit { Some(model) } else { pool };
            rows.iter()
                .filter_map(|row| {
                    let label = row["label"].as_str().unwrap_or_default();
                    let name = if model_limit {
                        Some(model.to_owned())
                    } else {
                        (!label.is_empty()).then(|| label.to_owned())
                    };
                    // By its length, as the label changes with the language.
                    let minutes = row["minutes"].as_i64().or_else(|| window_minutes(label));
                    let key = match minutes {
                        _ if model_limit || label.is_empty() => id.to_owned(),
                        Some(minutes) => format!("{id}#{minutes}"),
                        None => format!("{id}#{label}"),
                    };
                    let display_label = match detail {
                        Some(detail) if row_count > 1 && !label.is_empty() => {
                            format!("{detail}\u{2003}{label}")
                        }
                        Some(detail) => detail.to_owned(),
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
        rings.splice(
            at..at,
            found.into_iter().filter(|r| !hidden.contains(&r.key)),
        );
    }
    rings
}

/// Rings left after applying the user's per-provider and per-ring edge-bar visibility filter.
pub(crate) fn visible_rings(board: &Value, hidden: &[String]) -> Vec<Ring> {
    quota_rows(board, hidden, false)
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

/// Use the localized short duration only when the normal window name would be cut off.
/// The stored key, tooltip, provider settings and report keep the original window.
fn fit_window_labels(rings: &mut [Ring], k: &rune_kit::Kit) {
    let style = crate::theme::font(k, 12.0, 400.0);
    let width = |s: &str| rune::text::measure(s, &[], style, None).0.ceil();
    for ring in rings {
        let (Some(name), Some((_, span))) = (&mut ring.name, ring.key.rsplit_once('#')) else {
            continue;
        };
        if width(name) <= LABEL_WIDTH {
            continue;
        }
        let short = match span.parse::<i64>() {
            Ok(10_080) => crate::theme::tr("7 天"),
            Ok(1_440) => crate::theme::tr("天"),
            Ok(m) if m > 0 && m % 60 == 0 => {
                genmubot_client_core::i18n::t("{0} 小时", &[&(m / 60).to_string()])
            }
            _ => continue,
        };
        if width(&short) > LABEL_WIDTH {
            continue;
        }
        if let Some(base) = ring.display_label.strip_suffix(name.as_str())
            && (base.is_empty() || base.ends_with('\u{2003}'))
        {
            ring.display_label = format!("{base}{short}");
        }
        *name = short;
    }
}

/// Quotas are grouped by CLI. Keep the first minimum on ties, in the same order as the tables.
/// The strip can shed labels on a short desktop without losing rows from the preview.
fn fitted(limits: &[Ring], room: f32) -> Vec<Ring> {
    let mut rings: Vec<_> = limits
        .chunk_by(|a, b| a.provider == b.provider)
        .filter_map(|group| group.iter().min_by_key(|r| r.left).cloned())
        .collect();
    for ring in &mut rings {
        ring.mark.clone_from(&ring.provider);
    }
    if height(&rings) > room {
        for ring in &mut rings {
            ring.name = None;
        }
    }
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
    let spec = rune::OverlaySpec::new("Genmubot usage", (STRIP_WINDOW, height(&[])), view)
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
    let edge = Edge::new(
        main,
        at,
        place,
        #[cfg(target_os = "macos")]
        window,
    );
    let position = edge.position.clone();
    let handle = app.overlay(spec.poll(tick), edge);
    let own = handle.clone();
    handle.update(move |edge, _| edge.handle = Some(own));
    Bar {
        handle,
        last: None,
        position,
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
        if !state.moves_bots() {
            state.usage_edge_computer = None;
        }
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
        let shown = quota_rows(&board, &state.usage_edge_hidden, true);
        let enabled = state.usage_edge
            && state.ready
            && !shown.is_empty()
            && !crate::view::island_dock::usage_present(state);
        if !enabled {
            state.usage.edge = false;
        }
        let wanted = enabled.then(|| {
            let mut wanted = Shown {
                look: Look::of(state),
                rings: shown,
                limits: board,
                today: Value::Null,
                report: Value::Null,
                error: None,
                days: state.usage.days,
                unit: state.usage.unit,
                today_open: state.usage.today_open,
                wide: state.usage.wide,
                export_busy: state.usage.export_busy,
                notice: state.usage.notice.clone(),
                storage: storage_page(state),
                boot: Value::Null,
                bots: Vec::new(),
                computer,
                primary_name: crate::view::primary_computer(state, "/computers"),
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
                    edge.primary_name = shown.primary_name.clone();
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
                    view.usage.today_open = shown.today_open;
                    view.usage.wide = shown.wide;
                    view.usage.export_busy = shown.export_busy;
                    view.usage.notice = shown.notice;
                    apply_storage(view, shown.storage);
                    view.boot = shown.boot;
                    view.bots = shown.bots;
                    edge.refresh(shown.rings, bottom_margin, tx);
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
                (edge.hover, edge.reveal, edge.slide) = (false, 0.0, None);
                edge.axis = None;
                edge.dragged = false;
                edge.doubled = None;
                edge.named = None;
                edge.turned = 0.0;
                edge.place(bottom_margin);
                edge.position.set(None);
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

/// GENMUBOT_SCENE_EDGE_SLOW=8, in a scene: the card's moves take that many times as long, to
/// be looked at one frame at a time.
fn slowed() -> f32 {
    #[cfg(feature = "fixtures")]
    if let Some(times) = std::env::var("GENMUBOT_SCENE_EDGE_SLOW")
        .ok()
        .and_then(|times| times.parse().ok())
    {
        return times;
    }
    1.0
}

/// How far `p` is through the part of the whole from `from` to `to`.
fn span(p: f32, (from, to): (f32, f32)) -> f32 {
    ((p - from) / (to - from)).clamp(0.0, 1.0)
}

/// A CLI in the card: its rings, its name row from the card's top, and how far its windows
/// have unfolded.
struct Listed {
    rings: std::ops::Range<usize>,
    y: f32,
    open: f32,
}

/// The card as far as it has opened: the slab's top from the bar's, its height and width, how
/// far the rings have travelled to their name rows, and each CLI.
struct Opened {
    top: f32,
    height: f32,
    width: f32,
    gap: f32,
    reach: f32,
    overflow: f32,
    travel: f32,
    listed: Vec<Listed>,
}

fn windows_height(rows: &[Ring]) -> f32 {
    NAMES + rows.iter().map(|r| 1.0 + r.row_height).sum::<f32>()
}

/// Lay out the finished table once per sample. Only its reveal changes as the rings move.
/// Routing through a list of headings would first squash the slab, then stretch it again.
fn opened(
    rings: &[Ring],
    bar: f32,
    captioned: bool,
    wide: f32,
    p: f32,
    rested: f32,
    room: f32,
) -> Opened {
    let travel = ease(span(p, TRAVEL));
    let down = span(p, UNFOLD);
    let mut listed: Vec<Listed> = Vec::new();
    for (i, ring) in rings.iter().enumerate() {
        match listed.last_mut() {
            Some(last) if rings[last.rings.start].provider == ring.provider => {
                last.rings.end = i + 1;
            }
            _ => listed.push(Listed {
                rings: i..i + 1,
                y: 0.0,
                open: 0.0,
            }),
        }
    }
    let count = listed.len();
    let lag = 0.20 / count.max(2) as f32;
    let each = 1.0 - lag * count.saturating_sub(1) as f32;
    let caption = if captioned { LINE + 6.0 } else { 0.0 };
    // Share spare height between the providers and both margins on a short display.
    let fixed = 2.0 * FILLET
        + caption
        + count as f32 * (HEAD + HEAD_GAP)
        + listed
            .iter()
            .map(|cli| windows_height(&rings[cli.rings.clone()]))
            .sum::<f32>();
    let gap = ((room - fixed) / (count + 1) as f32)
        .floor()
        .clamp(8.0, CARD_PAD);
    let mut y = FILLET + gap + caption;
    for (i, cli) in listed.iter_mut().enumerate() {
        let from = i as f32 * lag;
        cli.open = ease(span(down, (from, from + each)));
        cli.y = y;
        y += HEAD + HEAD_GAP + windows_height(&rings[cli.rings.clone()]) + gap;
    }
    let content = y + FILLET;
    let lines = content.min(room);
    Opened {
        gap,
        overflow: content - lines,
        reach: lines.max((bar + FILLET + KEEP).min(room)).max(bar),
        top: (rested.min(bar) + FILLET + KEEP - lines).max(0.0) * travel,
        height: lerp(bar, lines, travel),
        width: lerp(WIDTH, wide, ease(span(p, WIDEN))),
        travel,
        listed,
    }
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
            limits: Vec::new(),
            main,
            handle: None,
            at,
            position: Rc::default(),
            axis: None,
            dragged: false,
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
            preview_scroll: Rc::default(),
            open: false,
            grow: 0.0,
            from: None,
            pending: None,
            doubled: None,
            hover: false,
            reveal: 0.0,
            slide: None,
            pointed: 0.0,
            rested: 0.0,
            fit: CARD,
            columns: [0.0; 3],
            room: f32::MAX,
            press_watch: PressWatch::default(),
            computer: None,
            primary_name: crate::theme::tr("主服务器"),
            named: None,
            turned: 0.0,
            geo: Geo {
                top: at,
                size: (STRIP_WINDOW, bar),
                slab: [STRIP_WINDOW - WIDTH, 0.0, WIDTH, bar],
            },
        }
    }

    /// Update the tables with the slab. An outgoing scroll view must not linger over new rows.
    fn refresh(
        &mut self,
        rings: Vec<Ring>,
        bottom: impl Fn(f32) -> Option<f32>,
        tx: &mut rune::Tx,
    ) {
        let geometry = |edge: &Self| {
            (
                edge.fit,
                edge.columns,
                edge.limits.len(),
                edge.rings.len(),
                windows_height(&edge.limits),
            )
        };
        let previous = geometry(self);
        self.set_rings(rings, bottom);
        if self.reveal > 0.0 && previous != geometry(self) {
            tx.instant();
        }
    }

    fn set_rings(&mut self, rings: Vec<Ring>, bottom: impl Fn(f32) -> Option<f32>) {
        self.room = bottom(0.0).map_or(f32::MAX, |most| most - TOP);
        self.limits = rings;
        let k = crate::theme::with_system_unscaled(&self.view, false);
        fit_window_labels(&mut self.limits, &k);
        let rings = fitted(&self.limits, self.room);
        let clamped = fit_with_limit(self.at, bottom(height(&rings)));
        let changed = (clamped - self.at).abs() > 0.5;
        self.at = clamped;
        self.rings = rings;
        (self.fit, self.columns) = measure_preview(self, &k, screen_width());
        fit_preview_rows(&mut self.limits, &k, self.columns);
        self.place(bottom);
        if changed {
            self.save_position();
        }
    }

    /// The card under a resting pointer, as far as it has opened.
    fn opened(&self) -> Opened {
        opened(
            &self.limits,
            height(&self.rings),
            self.computer.is_some(),
            self.fit,
            self.reveal,
            self.rested,
            self.room,
        )
    }

    /// Where the window and the slab are: the bar or the card a resting pointer opens, and at
    /// `grow` the page, kept on screen, the slab growing left from the bezel and from one top
    /// to the other.
    fn layout(&self, bottom: impl Fn(f32) -> Option<f32>) -> Geo {
        let bar = height(&self.rings);
        let bar_top = fit_with_limit(self.at, bottom(bar));
        let card = self.opened();
        // The window holds the card fully open wherever the pointer rests, so it never resizes
        // under it.
        let reach = card.reach;
        let window_top = bar_top.min(fit_with_limit(self.at, bottom(reach)));
        let rest = [
            STRIP_WINDOW - card.width,
            (bar_top - window_top + card.top).min(reach - card.height),
            card.width,
            card.height,
        ];
        if self.grow == 0.0 && !self.open {
            return Geo {
                top: window_top,
                size: (STRIP_WINDOW, reach),
                slab: rest,
            };
        }
        let page = self.page(&bottom) + 2.0 * (FILLET + INSET);
        let page_top = fit_with_limit(self.at, bottom(page));
        let top = window_top.min(page_top);
        let e = ease(self.grow);
        let wide = self.card().max(CARD);
        let width = lerp(rest[2], self.card(), e);
        Geo {
            top,
            size: (LEFT + wide, (window_top + reach).max(page_top + page) - top),
            slab: [
                LEFT + wide - width,
                lerp(window_top + rest[1], page_top, e) - top,
                width,
                lerp(rest[3], page, e),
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
        self.position
            .set(self.axis.is_none().then(|| [self.at, height(&self.rings)]));
        self.geo = next;
    }

    fn save_position(&self) {
        let _ = std::fs::write(&self.place, self.at.round().to_string());
    }

    fn slide_to(&mut self, to: f32) {
        if self.slide.map_or(self.reveal, |(_, to, _)| to) != to {
            self.slide = Some((self.reveal, to, Instant::now()));
        }
    }

    fn advance_slide(&mut self) -> bool {
        let Some((from, to, start)) = self.slide else {
            return false;
        };
        // The moves ease themselves, so the card's own clock runs evenly.
        let whole = if to > from { OPEN } else { CLOSE };
        let span = whole.as_secs_f32() * (to - from).abs() * slowed();
        let t = if span == 0.0 || self.view.motion.reduced_motion() {
            1.0
        } else {
            (start.elapsed().as_secs_f32() / span).min(1.0)
        };
        if t >= 1.0 {
            self.reveal = to;
            self.slide = None;
        } else {
            self.reveal = lerp(from, to, t);
        }
        true
    }

    fn set_open(&mut self, open: bool) {
        self.pending = None;
        if self.open != open {
            self.open = open;
            if open {
                self.slide = None;
            } else {
                self.slide_to(0.0);
            }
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
        if self.dragged || self.open {
            return;
        }
        // The second click of a double-click, before or after the double itself is told.
        let doubled = self.doubled.is_some_and(|at| at.elapsed() < SINGLE);
        if self.pending.take().is_none() && !doubled {
            self.pending = Some(Instant::now());
        }
    }

    /// Route a wheel turn to the visible page. Only the resting strip switches computers.
    fn wheel(&mut self, dy: f32, tx: &mut rune::Tx) {
        let (key, scroll) = if self.open {
            ("usage-edge-card", &self.scrolled)
        } else if self.reveal > 0.0 || self.grow > 0.0 {
            self.turned = 0.0;
            if self.reveal < 1.0 || self.grow > 0.0 {
                return;
            }
            ("usage-edge-tables", &self.preview_scroll)
        } else {
            self.turned += dy;
            if self.turned.abs() >= NOTCH {
                let step = if self.turned > 0.0 { -1 } else { 1 };
                self.turned = 0.0;
                self.main.update(move |s, _| s.turn_edge_computer(step));
            }
            return;
        };
        let [at, most] = scroll.get();
        let to = (at - dy).clamp(0.0, most);
        if to == at {
            return;
        }
        scroll.set([to, most]);
        tx.scroll_to_instant(key, 0.0, to);
    }

    /// A button down while the pointer is off the card is a click somewhere else: fold it.
    fn outside(&mut self, pressed: bool) {
        if self.open && pressed && !self.hover {
            self.set_open(false);
        }
    }

    fn double(&mut self) {
        if self.dragged {
            return;
        }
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
        let span = GROW.as_secs_f32() * (to - from).abs() * slowed();
        let t = if span == 0.0 || self.view.motion.reduced_motion() {
            1.0
        } else {
            (start.elapsed().as_secs_f32() / span).min(1.0)
        };
        self.grow = lerp(from, to, t);
        if t >= 1.0 {
            self.from = None;
            if self.open {
                // Only retire the preview once the report covers it. Its eventual close
                // can then go straight to the bar, even when the bar is taller.
                self.reveal = 0.0;
            } else {
                // Releasing the report earlier swaps in the loading row mid-fold.
                self.main.update(|s, _| s.usage.edge = false);
            }
        }
        true
    }
}

/// The same quota mark and proportion in the desktop strip and the bookmark.
pub(crate) fn ring_mark(k: &rune_kit::Kit, ring: &Ring, size: f32) -> El {
    use crate::view::{parts::capped_arc, widget::nodes::arc};
    use std::f32::consts::{FRAC_PI_2, TAU};
    let tone = crate::theme::parse(&ring.color).unwrap_or(k.c.bg_accent);
    let share = f32::from(ring.left) / 100.0;
    let scale = size / RING;
    let (c, r, line) = (size / 2.0, size / 2.0 - 3.0 * scale, 3.5 * scale);
    let track = Shape::new().stroke_with(
        arc(c, c, r, 0.0, TAU),
        true,
        line,
        rune::LineCap::Round,
        k.c.text_base.alpha(0.18),
    );
    let mut fill = Shape::new();
    if share > 0.0 {
        let (from, to) = capped_arc(-FRAC_PI_2, -FRAC_PI_2 + share * TAU, line, r);
        fill = fill.stroke(arc(c, c, r, from, to), line, tone);
    }
    row()
        .size(size, size)
        .center()
        .child(canvas(track).size(size, size).absolute(0.0, 0.0))
        .child(
            canvas(fill)
                .size(size, size)
                .absolute(0.0, 0.0)
                // A new share mounts a new arc, which traces itself in.
                .key(format!("{}-{:?}-{}", ring.mark, ring.name, ring.left))
                .transition(rune::Transition::draw()),
        )
        .child(crate::view::panels::providers::provider_mark_at(
            &ring.mark,
            k,
            16.0 * scale,
        ))
}

/// Under a ring at rest: what is left, and the window or model it is for.
/// The usage page's colours for a share left: red at 10% or less, amber at 25% or less.
fn share_ink(k: &rune_kit::Kit, left: u8) -> rune::Color {
    match left {
        0..=10 => crate::theme::danger(k),
        11..=25 => k.c.warning.fg,
        _ => k.c.text_base,
    }
}

fn ring_words(k: &rune_kit::Kit, ring: &Ring) -> El {
    let share = text(format!("{}%", ring.left))
        .font(crate::theme::tnum(crate::theme::font(k, 12.0, 500.0)))
        .color(share_ink(k, ring.left))
        .a11y_hidden();
    let name = ring.name.as_ref().map(|name| {
        text(name.clone())
            .font(crate::theme::font(k, 12.0, 400.0))
            .color(k.c.text_muted)
            .max_w(LABEL_WIDTH)
            .max_lines(1)
            .truncate()
            .a11y_hidden()
    });
    col().w(WIDTH).items_center().child(share).children(name)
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
    let moving = edge.advance() | edge.advance_slide();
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
    if edge.from.is_some() || edge.slide.is_some() {
        tx.wake_after(Duration::ZERO);
    }
    if edge.visible {
        let shape = edge.geo;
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
                        if win::cut(hwnd, &polygon(edge.geo), scale) {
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

#[derive(Clone, Copy, Debug, PartialEq)]
enum Axis {
    Vertical,
    Detach,
}

fn drag_axis(dx: f32, dy: f32, can_detach: bool) -> Option<Axis> {
    if can_detach && dx <= -DETACH && -dx > dy.abs() {
        Some(Axis::Detach)
    } else if dy.abs() >= 5.0 && (!can_detach || dy.abs() >= dx.abs()) {
        Some(Axis::Vertical)
    } else {
        None
    }
}

fn drag(edge: &mut Edge, drag: &mut rune::Drag, tx: &mut rune::Tx) {
    // Rune accounts for a moved overlay in dx/dy, keeping the gesture anchored
    // even when a resize of the native surface is still in flight.
    if drag.phase == rune::Phase::Down {
        edge.axis = None;
        edge.dragged = false;
        drag.data = edge.at;
        return;
    }
    if drag.cancelled() {
        edge.at = drag.data;
        edge.axis = None;
        edge.dragged = true;
        edge.pending = None;
        edge.place(bottom_margin);
        return;
    }
    let (dx, dy) = (drag.dx, drag.dy);
    let detachable = !edge.open && edge.grow == 0.0 && drag.screen_point().is_some();
    let Some(axis) = edge.axis.or_else(|| drag_axis(dx, dy, detachable)) else {
        return;
    };
    edge.pending = None;
    edge.doubled = None;
    edge.dragged = true;
    edge.axis = (drag.phase != rune::Phase::Up).then_some(axis);
    if axis == Axis::Vertical {
        edge.at = fit_with_limit(drag.data + dy, bottom_margin(height(&edge.rings)));
    }
    edge.place(bottom_margin);
    if drag.phase == rune::Phase::Up {
        if axis == Axis::Vertical {
            edge.save_position();
        } else if detachable
            && dx <= -DETACH
            && let Some(screen) = drag.screen_point()
        {
            let scale = tx.scale();
            edge.main.update(move |s, tx| {
                crate::view::island_dock::release_usage_edge(s, screen, scale, tx);
            });
        }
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
                .grow(1.0)
                .min_w(0.0)
                .max_lines(1)
                .truncate(),
        )
        .children(usage::scan_status(&edge.view, k, width < usage::SHEET))
        .children(usage::page_tabs(edge, k, width))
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
    let inner = (width - 40.0).max(1.0);
    let computer = edge.computer.as_ref().map(|name| {
        let label = name.clone();
        crate::theme::Button::new(label.clone())
            .control_size(rune_kit::ControlSize::Mini)
            .label_with(move |style, ink| {
                row()
                    .center_y()
                    .min_w(0.0)
                    .shrink()
                    .gap(4.0)
                    .child(
                        text(label)
                            .font(style)
                            .color(ink)
                            .max_lines(1)
                            .shrink()
                            .truncate(),
                    )
                    .child(
                        rune::icon(&crate::view::icons::ARROW_RIGHT, 14.0)
                            .color(ink)
                            .a11y_hidden(),
                    )
            })
            .build(k)
            .key("usage-edge-computer-next")
            .max_w(inner * 0.60)
            .help(crate::theme::tr("切换"))
            .on_press(|edge: &mut Edge| {
                use crate::view::panels::usage::Host as _;
                edge.on_main(|s| s.turn_edge_computer(1));
            })
    });
    col()
        .w_full()
        .child(header)
        .children(usage::ranges(edge, k, inner).map(|line| line.px(20.0)))
        .child(
            col()
                .w_full()
                .pt(2.0)
                .px(20.0)
                .pb(20.0)
                .child(usage::panel_with_computer(edge, k, inner, computer)),
        )
        .on_layout_tx(|edge: &mut Edge, [.., height], tx| {
            if (edge.body - height).abs() <= 0.5 {
                tx.live_only();
                return;
            }
            // The mask moves immediately. A second layout spring would lag behind it.
            tx.instant();
            edge.body = height;
            edge.place(bottom_margin);
        })
}

fn usage_card(edge: &Edge, k: &rune_kit::Kit, visible: f32, opacity: f32) -> El {
    let width = edge.card();
    let version = (
        edge.page_revision,
        width.to_bits(),
        genmubot_client_core::i18n::locale(),
    );
    let page = rune::memo("usage-edge-page", version, || usage_page(edge, k, width));
    let card = crate::view::parts::bare_scrollbar(
        k,
        col()
            .key("usage-edge-card")
            .size(width, edge.page(bottom_margin))
            .absolute(0.0, INSET)
            .scroll(rune::ScrollSpec {
                stick_bottom: false,
            })
            .on_scroll_offset({
                let scrolled = edge.scrolled.clone();
                move |at: rune::ScrollPos| scrolled.set([at.offset[1], at.max[1]])
            })
            .child(page),
    );
    // Both fillets are outside the solid part of the surface.
    let fade = (width - visible).clamp(0.0, CORNER);
    let clip = col()
        .key("usage-edge-report-clip")
        .size(visible, edge.geo.slab[3] - 2.0 * FILLET)
        .absolute(0.0, FILLET)
        .clip_fade(0.0, 0.0, fade, fade)
        .opacity(opacity)
        .child(card);
    if opacity < 0.5 { clip.inert() } else { clip }
}

/// The CLI a ring's limit belongs to, as the card names it.
fn cli_name(ring: &Ring) -> &str {
    crate::view::panels::usage::PROVIDERS
        .iter()
        .find(|(id, _)| *id == ring.provider)
        .map_or_else(
            || ring.title.split(" · ").next().unwrap_or_default(),
            |(_, name)| *name,
        )
}

fn column_names() -> [String; 3] {
    ["额度", "重置", "剩余"].map(|name| genmubot_client_core::i18n::t(name, &[]))
}

/// Fit the longest heading or table, keeping the preview narrower than the report even
/// on small displays. All providers share columns. Preserve the remaining share.
fn measure_preview(edge: &Edge, k: &rune_kit::Kit, screen: Option<f32>) -> (f32, [f32; 3]) {
    let widest = (fit_card(REPORT, screen) - 2.0 * CARD_PAD).max(WIDTH);
    let cell = |words: &str, weight| {
        let style = crate::theme::tnum(crate::theme::font(k, 12.0, weight));
        // Leave a point at each edge for rounding when the row lands on device pixels.
        rune::text::measure(words, &[], style, None).0.ceil() + 2.0
    };
    let mut columns = column_names().map(|name| cell(&name, 600.0));
    for ring in &edge.limits {
        let cells = [
            cell(&ring.display_label, 500.0),
            cell(&ring.reset, 400.0),
            cell(&format!("{}%", ring.left), 500.0),
        ];
        for (column, cell) in columns.iter_mut().zip(cells) {
            *column = column.max(cell);
        }
    }
    let gutters = 6.0 * CELL + 2.0;
    let room = widest - 2.0 * CARD_PAD - gutters;
    // Keep enough room to tell two limits apart. A long reset can continue on the next line.
    let pair = (room - columns[2]).max(0.0);
    columns[0] = columns[0].min((pair - columns[1]).max(pair * 0.4));
    columns[1] = columns[1].min(pair - columns[0]);
    let wide = |words: &str, size| {
        rune::text::measure(words, &[], crate::theme::font(k, size, 600.0), None).0
    };
    let names = edge
        .limits
        .iter()
        .map(|ring| HEAD + 8.0 + wide(cli_name(ring), 13.0));
    let computer = edge.computer.iter().map(|name| wide(name, 12.0));
    let table = columns.iter().sum::<f32>() + gutters;
    let width = (names.chain(computer).fold(table, f32::max) + 2.0 * CARD_PAD)
        .ceil()
        .max(CARD_MIN)
        .min(widest);
    (width, columns)
}

/// Measure only when the data changes. The reveal and scroll range use these same row heights.
fn fit_preview_rows(rings: &mut [Ring], k: &rune_kit::Kit, columns: [f32; 3]) {
    let height = |s: &str, weight, width: f32| {
        let style = crate::theme::tnum(crate::theme::font(k, 12.0, weight));
        let lines = rune::text::measure_lines_with(
            s,
            style,
            Some((width - 1.0).max(1.0)),
            rune::text::RichLayoutOptions::new().wrap_anywhere(),
        )
        .len()
        .clamp(1, CELL_LINES);
        ROW + (lines - 1) as f32 * LINE
    };
    for ring in rings {
        ring.row_height = height(&ring.display_label, 500.0, columns[0]).max(height(
            &ring.reset,
            400.0,
            columns[1],
        ));
    }
}

/// A CLI's limits as a table: its columns named on a tinted band, then a row a window, a line
/// between two rows and between two columns, every cell starting at its column's left. The
/// middle column takes what room is left.
fn table(k: &rune_kit::Kit, rings: &[Ring], columns: [f32; 3]) -> El {
    let words = |words: String, weight, color| {
        text(words)
            .font(crate::theme::tnum(crate::theme::font(k, 12.0, weight)))
            .color(color)
    };
    let wrapped = |text: String, weight, color| {
        words(text, weight, color)
            .max_lines(CELL_LINES)
            .wrap_anywhere()
            .w_full()
    };
    let line = |cells: [El; 3], height: f32| {
        let [limit, reset, left] = cells.map(|cell| row().h_full().px(CELL).center_y().child(cell));
        row()
            .w_full()
            .h(height)
            .child(limit.w(columns[0] + 2.0 * CELL))
            .child(crate::theme::column_rule(k, 0.0))
            .child(reset.grow(1.0).min_w(0.0))
            .child(crate::theme::column_rule(k, 0.0))
            .child(left.w(columns[2] + 2.0 * CELL))
    };
    let names = column_names().map(|name| words(name, 600.0, k.c.text_weak).truncate());
    let mut table = crate::theme::inset(k).child(
        line(names, NAMES)
            .corners([crate::theme::radius::MD, crate::theme::radius::MD, 0.0, 0.0])
            .fill(crate::theme::inset_fill(k)),
    );
    for ring in rings {
        let reset = if ring.reset.is_empty() {
            "—".to_owned()
        } else {
            ring.reset.clone()
        };
        table = table.child(crate::theme::hairline(k)).child(line(
            [
                wrapped(ring.display_label.clone(), 500.0, k.c.text_base),
                wrapped(reset, 400.0, k.c.text_weak),
                words(format!("{}%", ring.left), 500.0, share_ink(k, ring.left)).truncate(),
            ],
            ring.row_height,
        ));
    }
    table
}

/// One ring travels to each CLI's heading. Its table includes all enabled limits.
fn face(edge: &Edge, k: &rune_kit::Kit, card: &Opened) -> El {
    let w = card.width;
    let wide = edge.fit;
    let travel = card.travel;
    // The words under a ring go as it leaves; the names come as it arrives.
    let under = 1.0 - ease(span(edge.reveal, (0.04, 0.24)));
    let named = ease(span(edge.reveal, (0.34, TRAVEL.1)));
    let size = lerp(RING, HEAD, travel);
    // Measure from the fixed screen edge. Interpolating from the moving left edge
    // would accelerate the marks a second time as the preview widens.
    let x = w - lerp(WIDTH / 2.0, wide - CARD_PAD - HEAD / 2.0, travel);
    let mut face = rune::el().size(w, card.height);
    let mut rest = FILLET + PAD + RING / 2.0;
    for (i, cli) in card.listed.iter().enumerate() {
        let first = &edge.limits[cli.rings.start];
        let name = cli_name(first);
        let y = lerp(rest, cli.y + HEAD / 2.0, travel);
        let mut mark = rune::el()
            .size(size, size)
            .absolute(x - size / 2.0, y - size / 2.0);
        if let Some(ring) = edge.rings.get(i) {
            rest += RING + DROP + LINE + GAP + if ring.name.is_some() { LINE } else { 0.0 };
            if under > 0.0 {
                face = face.child(
                    ring_words(k, ring)
                        .absolute(x - WIDTH / 2.0, y + size / 2.0 + DROP)
                        .opacity(under),
                );
            }
            if travel < 1.0 {
                mark = mark.role("progressbar").label(ring.tip.clone()).child(
                    ring_mark(k, ring, size)
                        .key(format!("usage-edge-ring-{}", ring.key))
                        .absolute(0.0, 0.0)
                        .opacity(1.0 - travel),
                );
            }
        }
        if travel > 0.0 {
            mark = mark.child(
                crate::view::panels::providers::brands::tile(&first.provider, size, k)
                    .key(format!("usage-edge-tile-{}", first.provider))
                    .absolute(0.0, 0.0)
                    .opacity(travel),
            );
        }
        face = face.child(mark);
        if named > 0.0 {
            let x = x + size / 2.0 + 8.0;
            let y = y - HEAD / 2.0;
            face = face.child(
                row()
                    .key(format!("usage-edge-name-{}", first.provider))
                    .h(HEAD)
                    .center_y()
                    .absolute(x, y)
                    .opacity(named)
                    .child(
                        text(name.to_owned())
                            .font(crate::theme::font(k, 13.0, 600.0))
                            .color(k.c.text_base)
                            .max_w(wide - 2.0 * CARD_PAD - HEAD - 8.0)
                            .max_lines(1)
                            .truncate(),
                    ),
            );
        }
        if cli.open > 0.0 {
            let unfolding = col()
                .key(format!("usage-edge-windows-{}", first.provider))
                .w(wide - 2.0 * CARD_PAD)
                .absolute(CARD_PAD, cli.y + HEAD + HEAD_GAP)
                .opacity(cli.open)
                .child(table(k, &edge.limits[cli.rings.clone()], edge.columns));
            face = face.child(if cli.open < 1.0 {
                unfolding
                    .h(windows_height(&edge.limits[cli.rings.clone()]) * cli.open)
                    .clip_rounded(crate::theme::radius::MD)
            } else {
                unfolding
            });
        }
    }
    // Another computer's limits say whose they are, over the first name.
    if let Some(computer) = edge.computer.as_ref().filter(|_| named > 0.0) {
        face = face.child(
            text(computer.clone())
                .key("usage-peek-device")
                .font(crate::theme::font(k, 12.0, 600.0))
                .color(k.c.text_muted)
                .max_w(wide - 2.0 * CARD_PAD)
                .max_lines(1)
                .truncate()
                .absolute(CARD_PAD, FILLET + card.gap)
                .opacity(named),
        );
    }
    // The computer the wheel just moved to, over the top of the rings for a moment.
    if edge.named.is_some() && edge.reveal == 0.0 {
        let name = edge
            .computer
            .clone()
            .unwrap_or_else(|| edge.primary_name.clone());
        face = face.child(
            row()
                .key("usage-edge-computer")
                .w(WIDTH - 6.0)
                .absolute(w - WIDTH + 3.0, FILLET)
                .py(2.0)
                .radius(crate::theme::radius::XS)
                .fill(k.c.bg_base.alpha(0.9))
                .center()
                .child(
                    text(name)
                        .font(crate::theme::font(k, 12.0, 600.0))
                        .color(k.c.text_base)
                        .max_w(WIDTH - 12.0)
                        .max_lines(1)
                        .truncate(),
                ),
        );
    }
    let face = face.absolute(0.0, -FILLET);
    if card.overflow == 0.0 || travel == 0.0 {
        edge.preview_scroll.set([0.0; 2]);
        return face;
    }

    // Leave the curved ends fixed. Shrink the scroll range with the returning rings so a
    // preview scrolled to the last CLI closes without snapping back to the first.
    let visible = card.height - 2.0 * FILLET;
    let viewport = col()
        .key("usage-edge-tables")
        .size(w, visible)
        .absolute(0.0, 0.0)
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .on_scroll_offset({
            let scroll = edge.preview_scroll.clone();
            move |at: rune::ScrollPos| scroll.set([at.offset[1], at.max[1]])
        })
        .child(
            rune::el()
                .size(w, visible + card.overflow * travel)
                .child(face),
        );
    crate::view::parts::bare_dialog_scroll(k, viewport)
}

fn view(edge: &Edge, cx: &mut Cx<Edge>) -> El {
    edge.view
        .motion
        .observe(edge.geo.size.0, false, cx.is_reduced_motion());
    crate::theme::observe(&edge.view, cx);
    let k = crate::theme::with_system_unscaled(&edge.view, cx.system_dark());
    let Geo {
        size,
        slab: [x, y, w, h],
        ..
    } = edge.geo;
    let e = ease(edge.grow);
    // The report enters from the left as the preview recedes into the screen edge.
    // Clip them at the same seam so two sets of labels can never paint over one another.
    let card = edge.opened();
    let retreat = (1.0 - e).powi(2);
    let remaining = (card.width * retreat).min(w);
    let seam = w - remaining;
    let fade = (card.width - remaining).min(CORNER);
    let preview = rune::el()
        .key("usage-edge-preview")
        .size(remaining, h - 2.0 * FILLET)
        .absolute(seam, FILLET)
        .clip_fade(0.0, 0.0, fade, fade)
        .opacity(retreat)
        .children((remaining > 0.0).then(|| face(edge, &k, &card)));
    let slab = col()
        .key("usage-edge")
        .size(w, h)
        .absolute(x, y)
        .clip_corners([CORNER, 0.0, 0.0, CORNER])
        .child(preview)
        .children((edge.open || edge.grow > 0.0).then(|| usage_card(edge, &k, seam, 1.0 - retreat)))
        .opacity(if edge.axis == Some(Axis::Detach) {
            0.55
        } else {
            1.0
        })
        .hit()
        .cursor(rune::Cursor::Pointer)
        .role("button")
        .label(crate::theme::tr("用量"))
        .on_drag(drag)
        .on_pointer_move_local(|edge: &mut Edge, at, _| {
            edge.pointed = at.y + edge.opened().top;
        })
        .on_press(|edge: &mut Edge, tx: &mut rune::Tx| {
            edge.press();
            if edge.pending.is_some() {
                tx.wake_after(SINGLE);
            }
        })
        .on_double_press(Edge::double);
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
    // Only the slab should trigger hover. The unused part of the preview window belongs to the
    // application underneath.
    let hovered = rune::el()
        .size(size.0, size.1)
        .hover_passes_below()
        .child(slab)
        .on_hover_change(|edge: &mut Edge, inside, tx| {
            edge.hover = inside;
            if !inside && !edge.open {
                edge.slide_to(0.0);
                tx.wake_after(Duration::ZERO);
            }
        });
    // Rune cancels this wait on exit or press, just as it does for a bookmark.
    let hovered = rune::el()
        .size(size.0, size.1)
        .child(hovered)
        .hover_passes_below()
        .hover_delays(DWELL, Duration::ZERO)
        .on_hover_change(|edge: &mut Edge, inside, tx| {
            if inside && !tx.pressing() && !edge.open && edge.grow == 0.0 && edge.pending.is_none()
            {
                if edge.reveal == 0.0 {
                    edge.rested = edge.pointed;
                }
                edge.slide_to(1.0);
                tx.wake_after(Duration::ZERO);
            }
        });
    root.child(hovered.absolute(0.0, 0.0))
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

/// Right, top, bottom and desktop units per point for the display hosting the strip.
/// Rune anchors to the screen on macOS and the work area on Windows.
fn placement() -> Option<(f32, f32, f32, f32)> {
    #[cfg(target_os = "macos")]
    {
        Some((mac::screen_width(), 0.0, mac::screen_height(), 1.0))
    }
    #[cfg(target_os = "windows")]
    {
        let (work, scale) = windows_work_area()?;
        Some((
            work.right as f32,
            work.top as f32,
            work.bottom as f32,
            scale as f32,
        ))
    }
}

/// Exclude intermediate drag positions so parked icons move only on release.
pub(crate) fn resting() -> Option<[f32; 2]> {
    super::EDGE.with_borrow(|slot| {
        let bar = slot.as_ref()?;
        bar.last.as_ref()?;
        bar.position.get()
    })
}

/// Reserve the resting strip for other widgets, regardless of hover or report size.
pub(crate) fn occupied() -> Option<[f32; 4]> {
    let [at, height] = resting()?;
    let (right, top, _, scale) = placement()?;
    let width = (WIDTH * scale).round();
    Some([
        right - width,
        top + (at * scale).round(),
        width,
        (height * scale).round(),
    ])
}

pub(crate) fn near_right((x, y): (f32, f32)) -> bool {
    placement().is_some_and(|(right, top, bottom, scale)| {
        let displays = rune::displays();
        let has_right_display = displays.iter().any(|d| {
            let [left, dtop, width, height] = d.native_bounds();
            left >= f64::from(right) - 2.0
                && (left..left + width).contains(&f64::from(right + 2.0))
                && (dtop..dtop + height).contains(&f64::from(y))
        });
        !has_right_display
            && (right - DETACH * scale..=right + DETACH * scale).contains(&x)
            && (top..bottom).contains(&y)
    })
}

/// Return a floating widget to the edge, with its top at the desktop drop point.
pub(crate) fn set_at(y: f32) {
    let Some((_, top, _, scale)) = placement() else {
        return;
    };
    super::EDGE.with_borrow(|slot| {
        if let Some(bar) = slot {
            bar.handle.update(move |edge, _| {
                edge.at = fit_with_limit(
                    ((y - top) / scale).max(TOP),
                    bottom_margin(height(&edge.rings)),
                );
                if edge.visible {
                    edge.place(bottom_margin);
                }
                edge.save_position();
            });
        }
    });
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
    // SAFETY: the desktop origin selects the primary monitor.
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
mod win {
    use std::{
        collections::HashSet,
        sync::{LazyLock, Mutex},
    };
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, POINT},
        Graphics::Gdi::{CreatePolygonRgn, WINDING},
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

    /// Cuts the window to the slab's outline. Points become pixels at `scale`.
    pub fn cut(hwnd: HWND, outline: &[[f32; 2]], scale: f64) -> bool {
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
        fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
        fn CGEventSourceCounterForEventType(state: i32, kind: u32) -> u32;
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
mod tests;
