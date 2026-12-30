//! One small shared window per chosen Bot. Only deliberate interaction opens a
//! conversation. Restoring, parking and receiving an approval never navigate.
use super::*;
use crate::view::{chat_drop, conversation, selection_bar};

pub(super) mod capture;
pub(super) mod face;
mod panel;
pub(crate) use panel::{REQUEST_PREFIX, ReplyRead, accepted, failed};

const SUPPORTED: bool = cfg!(any(target_os = "macos", target_os = "windows"));
const SIZE: f32 = 80.;
const SIDE: (f32, f32) = (SIZE, SIZE);

/// Local navigation, never part of the account's synced appearance. No IDs
/// means follow the actual main Bot, even if the list is reordered.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Settings {
    hidden: bool,
    #[serde(skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    quiet: std::collections::BTreeSet<String>,
    bots: Vec<String>,
    places: BTreeMap<String, Place>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct Place {
    frame: Frame,
    side: Option<Side>,
}

#[derive(Default)]
pub(crate) struct Desktop {
    pub(crate) settings: Settings,
    faces: BTreeMap<String, Face>,
    drag: Option<DragFace>,
    panel: Option<panel::Open>,
    // Receipts can arrive after the originating window has gone away.
    rollbacks: BTreeMap<String, panel::RollbackDraft>,
    capture: Option<capture::Selection>,
    pub(in crate::view) over: Option<String>,
    strip: Option<[f32; 4]>,
    displays_sig: Option<u64>,
    session: Option<u32>,
}

/// Closing a retired handle must not change a replacement Bot's visibility.
struct Window(rune::WindowHandle);
impl Drop for Window {
    fn drop(&mut self) {
        if !self.0.is_closed() {
            self.0.close();
        }
    }
}

struct DragFace {
    window: Window,
    id: String,
    shown: bool,
}

struct Face {
    window: Window,
    animation: crate::art::behavior::Characters,
    hovered: bool,
    dropping: bool,
    moved: bool,
    last: face::Status,
    activity: crate::desktop::notifications::Activity,
    arrived: Option<Instant>,
}

pub(crate) fn eligible(b: &Value) -> bool {
    selection_bar::askable(b)
        && b.str_nonempty("id").is_some()
        && b["deleted"] != true
        && b["hidden"] != true
        && !b["members"].is_array()
}

fn bot<'a>(s: &'a State, id: &str) -> Option<&'a Value> {
    s.bots.iter().find(|b| b["id"] == id && eligible(b))
}

impl Desktop {
    pub(crate) fn restore(&mut self, value: &Value) {
        let mut settings = serde_json::from_value::<Settings>(value.clone()).unwrap_or_default();
        let mut seen = HashSet::new();
        settings
            .bots
            .retain(|id| !id.is_empty() && seen.insert(id.clone()));
        settings
            .places
            .retain(|_, place| place.frame.validated().is_some());
        self.settings = settings;
    }

    pub(in crate::view) fn live(&self) -> bool {
        !self.faces.is_empty()
    }

    pub(in crate::view) fn pending(&self) -> bool {
        self.capture.is_some() || self.panel.as_ref().is_some_and(panel::Open::pending)
    }

    pub(crate) fn enabled(&self) -> bool {
        !self.settings.hidden
    }

    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        self.settings.hidden = !enabled;
        if !enabled {
            self.clear();
        }
    }

    fn clear(&mut self) {
        self.faces.clear();
        self.drag = None;
        self.panel = None;
        self.capture = None;
        self.over = None;
        self.displays_sig = None;
    }

    fn uses(&self, bot: &Value) -> bool {
        if self.settings.bots.is_empty() {
            bot["main"] == true
        } else {
            self.settings.bots.iter().any(|id| bot["id"] == id.as_str())
        }
    }

    pub(crate) fn selected(&self, b: &Value) -> bool {
        eligible(b) && self.uses(b)
    }

    pub(crate) fn animation(&self, id: &str) -> Option<&crate::art::behavior::Characters> {
        Some(&self.faces.get(id)?.animation)
    }

    pub(in crate::view) fn hit(&self, d: &rune::Drag, tx: &Tx) -> Option<String> {
        if self.faces.is_empty() {
            return None;
        }
        let screen = d.screen_point()?;
        let point = desktop_point(screen, tx.scale());
        self.faces.iter().find_map(|(id, w)| {
            let window = &w.window.0;
            if window.is_closed() || window.is_concealed() || window.is_minimized() == Some(true) {
                return None;
            }
            let local = relative_point(window.placement()?, point, 1.)?;
            #[cfg(any(target_os = "macos", windows))]
            if !crate::desktop::receives_drop(window, local, screen) {
                return None;
            }
            #[cfg(not(any(target_os = "macos", windows)))]
            let _ = local;
            Some(id.clone())
        })
    }

    pub(in crate::view) fn track(&mut self, d: &rune::Drag, tx: &Tx) {
        self.over = self.hit(d, tx);
    }

    fn key(&self, key: Option<&str>) -> Option<&str> {
        let key = key?;
        self.faces
            .iter()
            .find_map(|(id, face)| (face.window.0.key() == key).then_some(id.as_str()))
    }

    pub(super) fn occupied(&self, except: &str) -> impl Iterator<Item = [f32; 4]> + '_ {
        let omit = self.faces.get_key_value(except).map(|(id, _)| id.as_str());
        self.faces
            .keys()
            .filter(move |id| Some(id.as_str()) != omit)
            .filter_map(|id| {
                self.settings
                    .places
                    .get(id)
                    .map(|place| snap::rect(place.frame))
            })
    }
}

fn chosen(s: &State) -> Vec<String> {
    s.bots
        .iter()
        .filter(|b| s.island_dock.companions.selected(b))
        .filter_map(|b| b.str_nonempty("id").map(str::to_owned))
        .collect()
}

fn choose(s: &mut State, ids: Vec<String>) {
    let follow = ids.len() == 1 && bot(s, &ids[0]).is_some_and(|b| b["main"] == true);
    let desktop = &mut s.island_dock.companions;
    desktop.set_enabled(!ids.is_empty());
    // Retain the last choice when hiding the final Bot.
    if !ids.is_empty() {
        desktop.settings.bots = if follow { Vec::new() } else { ids };
    }
}

pub(crate) fn toggle(s: &mut State, id: &str) {
    if bot(s, id).is_none() {
        return;
    }
    let mut ids = chosen(s);
    if ids.iter().any(|key| key == id) {
        ids.retain(|key| key != id);
    } else {
        ids.push(id.to_owned());
    }
    choose(s, ids);
}

fn hide(s: &mut State, id: &str) {
    if s.island_dock.companions.faces.contains_key(id) {
        let mut ids = chosen(s);
        ids.retain(|k| k != id);
        choose(s, ids);
    }
}

fn supports(s: &State) -> bool {
    SUPPORTED
        && s.ready
        && s.bots_loaded
        && !s.snapshot_preview
        && !s.onboarding.active()
        && (s.backend_session.is_some() || s.fixture)
}

fn position(
    s: &State,
    id: &str,
    screens: &[rune::Display],
    drop_at: Option<(f32, f32)>,
) -> Option<Place> {
    let desk = &s.island_dock.companions;
    let prev = desk.settings.places.get(id);
    let requested = drop_at.or_else(|| prev.map(|p| snap::center_of(p.frame)));
    let target = requested.and_then(|at| snap::display_at(screens, at));
    let display = target
        .or_else(|| screens.iter().find(|d| d.primary))
        .or_else(|| screens.first())?;
    let area @ [x, y, w, h] = snap::work(display);
    let scale = display.scale;
    let d = unit(scale);
    let point = requested
        .filter(|_| target.is_some())
        .unwrap_or((x + w, y + h - 92. * d));
    let side = if drop_at.is_some() {
        snap::closest_outer(
            area,
            point,
            scale,
            None,
            snap::outer_sides(screens, display, point),
        )
    } else if let Some(last) = prev.filter(|_| target.is_some()) {
        last.side
    } else {
        Some(Side::Right)
    };
    let mut occupied = snap::occupied(s, "");
    occupied.extend(desk.occupied(id));
    let slot = |edge| snap::slot_for(area, scale, edge, point, &occupied, SIZE);
    if let Some(edge) = side {
        for side in [edge, Side::Right, Side::Left, Side::Bottom, Side::Top] {
            if let Some(frame) = slot(side) {
                return Some(Place {
                    frame,
                    side: Some(side),
                });
            }
        }
    }
    let px = |n: f32| (n * scale as f32 / d).round() as i32;
    let size = (px_u32(SIZE, scale), px_u32(SIZE, scale));
    let (origin, work) = display.work_area();
    let position = fit(
        (
            px(point.0) - size.0 as i32 / 2,
            px(point.1) - size.1 as i32 / 2,
        ),
        size,
        origin,
        work,
    );
    let frame = Frame {
        position,
        size,
        scale,
    };
    Some(Place { frame, side: None })
}

pub(super) fn place(
    s: &mut State,
    id: &str,
    at: Option<(f32, f32)>,
    displays: &[rune::Display],
) -> bool {
    let Some(place) = position(s, id, displays, at) else {
        return false;
    };
    let desk = &mut s.island_dock.companions;
    let prev = desk.settings.places.get(id).copied();
    if let Some(w) = desk.faces.get(id) {
        if prev.is_some_and(|old| (old.frame.scale - place.frame.scale).abs() > 1e-3) {
            w.window.0.resize_instant(SIDE);
        }
        let [x, y, ..] = snap::rect(place.frame);
        if desk.panel.as_ref().is_some_and(|p| p.id == id)
            && prev.is_none_or(|v| {
                v.frame.position != place.frame.position
                    || (v.frame.scale - place.frame.scale).abs() > 1e-3
            })
        {
            desk.panel = None;
        }
        move_window(&w.window.0, x, y);
    }
    desk.settings.places.insert(id.to_owned(), place);
    true
}

pub(in crate::view) fn drop_item(s: &mut State, id: &str, item: chat_drop::Item, tx: &mut Tx) {
    panel::receive(s, id, tx, panel::Input::Source(item));
}

// The preview is not a selected Bot. It must not change visibility, parking
// slots or the active chat until a drop on the desktop is accepted.
pub(in crate::view) fn follow(s: &mut State, id: &str, drag: &rune::Drag, tx: &mut Tx) -> bool {
    let Some(screen) = drag
        .screen_point()
        .filter(|_| supports(s) && !drag.cancelled() && bot(s, id).is_some())
    else {
        cancel_drag(s);
        return false;
    };
    let scale = tx.scale();
    let point = desktop_point(screen, scale);
    let grab = [SIZE / 2.; 2];
    let desk = &mut s.island_dock.companions;
    if let Some(d) = &desk.drag
        && d.id == id
        && !d.window.0.is_closed()
    {
        follow_pointer(&d.window.0, point, grab, scale);
        return d.shown;
    }
    let scale = f64::from(scale);
    let size = px_u32(SIZE, scale);
    let position = grabbed_origin(point, grab, scale);
    let frame = WindowPlacement {
        position,
        content_position: position,
        content_size: (size, size),
        scale,
        ..Default::default()
    };
    desk.drag = Some(DragFace {
        window: open_face(frame, true, tx),
        id: id.to_owned(),
        shown: false,
    });
    false
}

pub(in crate::view) fn cancel_drag(s: &mut State) {
    s.island_dock.companions.drag = None;
}

pub(in crate::view) fn dragging(s: &State) -> bool {
    s.island_dock.companions.drag.is_some()
}

pub(in crate::view) fn carried(s: &State, k: &Kit) -> Option<El> {
    let d = s.island_dock.companions.drag.as_ref()?;
    let ([x, y], id, _) = s.bot_carried.as_ref()?;
    if d.shown || d.id != *id {
        return None;
    }
    let scale = 1. / theme::zoom(s);
    Some(
        face::preview(s, bot(s, id)?, k.dark)
            .absolute(x - SIZE / 2., y - SIZE / 2.)
            .scale(scale)
            .raise(),
    )
}

pub(in crate::view) fn detach(s: &mut State, id: &str, drag: &rune::Drag, tx: &mut Tx) -> bool {
    let preview = s.island_dock.companions.drag.take();
    if !supports(s) || drag.cancelled() || bot(s, id).is_none() {
        return false;
    }
    let Some(screen) = drag.screen_point() else {
        return false;
    };
    let point = desktop_point(screen, tx.scale());
    let covers = |h: &rune::WindowHandle| {
        !h.is_closed()
            && !h.is_concealed()
            && h.is_minimized() != Some(true)
            && h.placement().is_some_and(|p| inside(p, point))
    };
    if crate::desktop::main_window().is_some_and(|h| covers(&h))
        || s.island_dock
            .windows
            .values()
            .filter_map(|w| w.handle.as_ref())
            .chain(s.popouts.open_windows())
            .any(covers)
    {
        return false;
    }
    if !place(s, id, Some(point), &rune::displays()) {
        return false;
    }
    let mut ids = if s.island_dock.companions.enabled() {
        chosen(s)
    } else {
        Vec::new()
    };
    if !ids.iter().any(|key| key == id) {
        ids.push(id.to_owned());
    }
    choose(s, ids);
    if let Some(d) = preview
        && d.id == id
        && !s.island_dock.companions.faces.contains_key(id)
        && !d.window.0.is_closed()
        && d.window.0.set_click_through(false).is_ok()
    {
        let target_frame = s.island_dock.companions.settings.places[id].frame;
        if d.window
            .0
            .scale()
            .is_some_and(|sc| (sc - target_frame.scale).abs() > 1e-3)
        {
            d.window.0.resize_instant(SIDE);
        }
        let [x, y, ..] = snap::rect(target_frame);
        move_window(&d.window.0, x, y);
        attach(s, id, d.window);
    }
    tx.instant();
    true
}

pub(super) fn dock_to_workbench_at(
    point: (f32, f32),
    main: Option<WindowPlacement>,
    exposed: impl FnOnce([f32; 2]) -> bool,
) -> bool {
    let Some(frame) = main else {
        return false;
    };
    !frame.minimized && relative_point(frame, point, 1.0).is_some_and(exposed)
}

fn dock_to_workbench(point: (f32, f32), _screen: (i32, i32)) -> bool {
    let Some(main) = crate::desktop::main_window() else {
        return false;
    };
    if main.is_closed() || main.is_concealed() || main.is_minimized() == Some(true) {
        return false;
    }
    dock_to_workbench_at(point, main.placement(), |local| {
        #[cfg(any(target_os = "macos", windows))]
        {
            crate::desktop::receives_drop(&main, local, _screen)
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = local;
            true
        }
    })
}

fn options(size: (f32, f32)) -> rune::WindowOptions {
    crate::app_spec::auxiliary_window()
        .always_on_top(true)
        .resizable(false)
        .min_size(size)
        .max_size(size)
        .macos(|m| m.accepts_first_mouse(true).shadow(false))
}

fn face_options(size: (f32, f32), preview: bool) -> rune::WindowOptions {
    options(size).click_through(preview).macos(|m| {
        m.nonactivating_panel(true)
            .accepts_first_mouse(true)
            .shadow(false)
    })
}

fn face_placed(s: &mut State, p: WindowPlacement, tx: &mut Tx) -> bool {
    if !p.minimized
        && !p.maximized
        && !p.full_screen
        && let Some(id) = s
            .island_dock
            .companions
            .key(tx.window_key())
            .map(str::to_owned)
        && !s
            .island_dock
            .companions
            .faces
            .get(&id)
            .is_some_and(|f| f.moved)
        && let Some(place) = s.island_dock.companions.settings.places.get_mut(&id)
        && place.side.is_none()
        && let Some(frame) = Some(Frame::from(p)).filter(|f| f.validated().is_some())
    {
        place.frame = frame;
    }
    false
}

fn key() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!("desktop-bot-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

fn spawn(s: &mut State, id: &str, tx: &mut Tx) {
    let Some(frame) = s
        .island_dock
        .companions
        .settings
        .places
        .get(id)
        .and_then(|place| place.frame.validated())
    else {
        return;
    };
    attach(s, id, open_face(frame, false, tx));
}

fn open_face(frame: WindowPlacement, preview: bool, tx: &mut Tx) -> Window {
    let spec = rune::SharedWindowSpec::new(key(), tr("桌面 Bot"), SIDE, face::view)
        .options(face_options(SIDE, preview))
        .window_placement(frame)
        .open_inactive()
        .poll(face::tick)
        .on_placement(face_placed)
        .on_close_request(|s: &mut State, tx| {
            if !rune::quitting()
                && let Some(id) = s
                    .island_dock
                    .companions
                    .key(tx.window_key())
                    .map(str::to_owned)
            {
                hide(s, &id);
            }
            rune::CloseResponse::Close
        });
    #[cfg(target_os = "macos")]
    let spec = spec.on_created(crate::desktop::window_size::prepare_widget);
    Window(tx.open_shared_window(spec))
}

fn attach(s: &mut State, id: &str, window: Window) {
    let Some(b) = bot(s, id) else { return };
    let last = face::status(s, b);
    let mut activity = crate::desktop::notifications::Activity::default();
    activity.observe(b);
    s.island_dock.companions.faces.insert(
        id.to_owned(),
        Face {
            window,
            last,
            activity,
            animation: Default::default(),
            moved: false,
            hovered: false,
            dropping: false,
            arrived: None,
        },
    );
}

pub(crate) fn poll(s: &mut State, tx: &mut Tx) -> bool {
    poll_on(s, tx, rune::displays)
}

pub(super) fn poll_on(
    s: &mut State,
    tx: &mut Tx,
    monitors: impl FnOnce() -> Vec<rune::Display>,
) -> bool {
    if !SUPPORTED || (s.fixture && s.boot["_desktop_bots"] != true) {
        return false;
    }
    let session = s.backend_session.or(s.fixture.then_some(0));
    let desk = &mut s.island_dock.companions;
    if desk.session != session {
        desk.clear();
        desk.rollbacks.clear();
        desk.session = session;
    }
    if let Some(d) = &s.island_dock.companions.drag
        && (!supports(s)
            || d.window.0.is_closed()
            || !s.bot_carried.as_ref().is_some_and(|(_, id, _)| *id == d.id)
            || bot(s, &d.id).is_none())
    {
        cancel_drag(s);
    }
    if !supports(s) || !s.island_dock.companions.enabled() {
        let live = !s.island_dock.companions.faces.is_empty();
        if live {
            s.island_dock.companions.clear();
        }
        return live;
    }
    let ids = chosen(s);
    let desk = &mut s.island_dock.companions;
    let before = desk.faces.len();
    desk.faces
        .retain(|id, face| ids.contains(id) && !face.window.0.is_closed());
    let mut changed = before != desk.faces.len();
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    let strip = crate::desktop::edge::occupied();
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let strip = None;
    let displays = monitors();
    let sig = (!displays.is_empty()).then(|| snap::displays_signature(&displays));
    let desk = &mut s.island_dock.companions;
    let monitors_changed = sig.is_some() && desk.displays_sig != sig;
    desk.displays_sig = sig;
    let repack = desk.strip != strip || monitors_changed;
    desk.strip = strip;
    for id in ids {
        let desk = &s.island_dock.companions;
        let add = !desk.faces.contains_key(&id);
        let align = repack
            && desk
                .settings
                .places
                .get(&id)
                .is_some_and(|p| p.side.is_some() || monitors_changed);
        if (add || align) && place(s, &id, None, &displays) {
            if add {
                spawn(s, &id, tx);
            }
            changed = true;
        }
    }
    changed | face::poll(s, tx) | capture::poll(s, tx) | panel::poll(s, tx)
}
