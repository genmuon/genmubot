//! Transient clocks for the original BotFace parts. No profile or account data is saved here.
use super::frames::{self, Activity, Pose};
use crate::model::State;
use rune::{Live, Pick, Tx};
use serde_json::Value;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::Duration,
};

pub(crate) use super::frames::Mood;

/// The gear plate's side in art units: the 56-unit canvas with `ROOM` on both sides.
const ROOMY: f32 = 56.0 + 2.0 * super::ROOM;

pub(crate) struct Track {
    pub key: String,
    pub bounds: Live<[f32; 4]>,
    pub body: Live<[f32; 4]>,
    pub body_offset: Live<[f32; 2]>,
    /// The gear's plate: the body's rect grown by `ROOM` on every side.
    pub gear: Live<[f32; 4]>,
    pub gear_offset: Live<[f32; 2]>,
    pub face: Live<[f32; 2]>,
    pub gaze: Live<[f32; 2]>,
    pub eyes: [Live<[f32; 4]>; 2],
    pub eye_offsets: [Live<[f32; 2]>; 2],
    pub eyes_opacity: Live<f32>,
    pub glad: Live<[f32; 4]>,
    pub glad_offset: Live<[f32; 2]>,
    pub glad_opacity: Live<f32>,
    pub float: Live<[f32; 2]>,
    pub ears: [Live<[f32; 4]>; 2],
    pub ear_offsets: [Live<[f32; 2]>; 2],
    pub zzz: [(Live<[f32; 2]>, Live<f32>); 3],
    /// The head's, the antenna's and each ear's turn in radians, live: a face that sways all the
    /// time turns without running the view.
    pub turn: Live<f32>,
    pub sway: Live<f32>,
    pub ear_turn: [Live<f32>; 2],
    pub sleeping: Cell<bool>,
    visible: Cell<bool>,
    seen: Cell<u64>,
    size: f32,
    seed: f64,
    activity: Cell<Activity>,
    follow: bool,
    control_hover: Cell<Option<bool>>,
    hover: Cell<Option<f64>>,
    done: Cell<Option<f64>>,
    poke: Cell<Option<f64>>,
    busy: Cell<bool>,
}

impl Track {
    fn new(
        key: String,
        size: f32,
        seed: &str,
        activity: Activity,
        follow: bool,
        generation: u64,
    ) -> Self {
        Self {
            key,
            bounds: Live::new([0.0; 4]),
            body: Live::new([0.0, 0.0, size, size]),
            body_offset: Live::new([0.0; 2]),
            gear: Live::new([0.0, 0.0, size * ROOMY / 56.0, size * ROOMY / 56.0]),
            gear_offset: Live::new([-super::ROOM * size / 56.0; 2]),
            face: Live::new([0.0; 2]),
            gaze: Live::new([0.0; 2]),
            eyes: std::array::from_fn(|_| Live::new([0.0; 4])),
            eye_offsets: std::array::from_fn(|_| Live::new([0.0; 2])),
            eyes_opacity: Live::new(1.0),
            glad: Live::new([0.0, 0.0, size, size]),
            glad_offset: Live::new([0.0; 2]),
            glad_opacity: Live::new(0.0),
            float: Live::new([0.0; 2]),
            ears: std::array::from_fn(|_| Live::new([0.0, 0.0, size, size])),
            ear_offsets: std::array::from_fn(|_| Live::new([0.0; 2])),
            zzz: std::array::from_fn(|_| (Live::new([0.0; 2]), Live::new(0.0))),
            turn: Live::new(0.0),
            sway: Live::new(0.0),
            ear_turn: std::array::from_fn(|_| Live::new(0.0)),
            sleeping: Cell::new(false),
            visible: Cell::new(false),
            seen: Cell::new(generation),
            size,
            seed: frames::phase(seed),
            activity: Cell::new(activity),
            follow,
            control_hover: Cell::new(None),
            hover: Cell::new(None),
            done: Cell::new(None),
            poke: Cell::new(None),
            busy: Cell::new(activity.busy),
        }
    }

    /// Whether the view must run again: only when the face falls asleep or wakes.
    fn publish(&self, p: Pose, now: f64) -> bool {
        let unit = self.size / 56.0;
        // Keep the layout frame rooted at zero. Memoized descendants in scroll views
        // rebase layout frames; positioning belongs in the presentation offset lane.
        let publish_rect = |frame: &Live<[f32; 4]>, offset: &Live<[f32; 2]>, rect: [f32; 4]| {
            frame.set([0.0, 0.0, rect[2], rect[3]]);
            offset.set([rect[0], rect[1]]);
        };
        let rect = |sx: f32, sy: f32| {
            [
                (1.0 - sx) * self.size * 0.5,
                (1.0 - sy) * self.size * (34.0 / 56.0) + p.y * unit,
                self.size * sx,
                self.size * sy,
            ]
        };
        publish_rect(&self.body, &self.body_offset, rect(p.scale[0], p.scale[1]));
        // The gear's larger plate squashes about the same point of the canvas as the body.
        publish_rect(
            &self.gear,
            &self.gear_offset,
            [
                (28.0 - (28.0 + super::ROOM) * p.scale[0]) * unit,
                (34.0 - (34.0 + super::ROOM) * p.scale[1] + p.y) * unit,
                ROOMY * p.scale[0] * unit,
                ROOMY * p.scale[1] * unit,
            ],
        );
        let cat = self.activity.get().cat;
        self.face.set(if cat {
            [0.0; 2]
        } else {
            [
                p.gaze[0] * 0.45 * unit * p.scale[0],
                p.gaze[1] * 0.45 * unit * p.scale[1],
            ]
        });
        let eye_share = if cat { 1.0 } else { 0.55 };
        self.gaze.set([
            p.gaze[0] * eye_share * unit * p.scale[0],
            p.gaze[1] * eye_share * unit * p.scale[1],
        ]);
        for (i, cx) in [24.96, 39.04].into_iter().enumerate() {
            let [sx, sy] = [p.eyes[i][0] * p.scale[0], p.eyes[i][1] * p.scale[1]];
            publish_rect(
                &self.eyes[i],
                &self.eye_offsets[i],
                [
                    ((cx - 32.0) * p.scale[0] + 28.0 - 2.46 * sx) * unit,
                    ((40.26 - 40.0) * p.scale[1] + 34.0 - 4.0 * sy + p.y) * unit,
                    4.92 * sx * unit,
                    8.0 * sy * unit,
                ],
            );
        }
        self.eyes_opacity.set(p.eyes_opacity);
        publish_rect(
            &self.glad,
            &self.glad_offset,
            rect(p.scale[0], p.scale[1] * p.glad_scale),
        );
        self.glad_opacity.set(p.glad);
        self.float.set([0.0, p.float * unit]);
        self.turn
            .set((p.turn + if cat { 0.0 } else { p.gaze[0] * 0.8 }).to_radians());
        self.sway.set(p.sway.to_radians());
        if cat {
            for (ear, offset) in self.ears.iter().zip(&self.ear_offsets) {
                publish_rect(ear, offset, rect(p.scale[0], p.scale[1] * p.ear_scale));
            }
            for (index, (offset, opacity)) in self.zzz.iter().enumerate() {
                let t = (now - index as f64 * 1.13).rem_euclid(3.4) / 3.4;
                // bf-cat-zzz: the z's float in their own layer, outside the tilted head.
                let t = rune::Easing::cubic(0.0, 0.0, 0.58, 1.0).eval(t as f32);
                offset.set([9.0 * t * unit, -15.0 * t * unit]);
                opacity.set(if p.zzz {
                    if t < 0.15 {
                        t / 0.15 * 0.9
                    } else {
                        0.9 * (1.0 - t) / 0.85
                    }
                } else {
                    0.0
                });
            }
            for (live, value) in self.ear_turn.iter().zip(p.ears) {
                live.set(value.to_radians());
            }
        }
        self.sleeping.replace(p.zzz) != p.zzz
    }
}

#[derive(Default)]
struct Scene {
    generation: u64,
    serial: u64,
    counts: HashMap<String, usize>,
    tracks: HashMap<String, Rc<Track>>,
    clock: f64,
    /// When the faces were last asked whether anything covers them.
    looked: Option<f64>,
    wall: Option<f64>,
    visible: bool,
    next: Option<f64>,
    pointer: Option<[f32; 2]>,
    pressed: bool,
    arrival: Option<Arrival>,
}

#[derive(Clone)]
pub(crate) struct Arrival {
    pub bot: Value,
    pub offset: Live<[f32; 2]>,
    pub canvas: Rc<Cell<[f32; 2]>>,
    pub(super) painter: Rc<RefCell<Option<super::arrival::Painter>>>,
    start: f64,
}

/// How often a face asks whether a clip or a card covers it. The answer runs no view, but each
/// ask walks the drawn tree, so not on every tick.
// Known limit: a face scrolled into view starts moving up to a quarter second late.
const LOOK: f64 = 0.25;

#[derive(Default)]
pub(crate) struct Characters {
    scene: RefCell<Scene>,
    reduced: Cell<bool>,
    enabled: Cell<bool>,
    viewport: Cell<[f32; 2]>,
    /// Device pixels per layout point on screen: the display's scale times the page zoom.
    pub(crate) pixels: Cell<f32>,
}

impl Characters {
    /// A detached list can rebuild many times without the workbench drawing a frame.
    /// Start occurrence numbers afresh, but keep tracks mounted in either window.
    pub(crate) fn begin_view(&self) {
        let mut scene = self.scene.borrow_mut();
        scene.generation = scene.generation.wrapping_add(1);
        scene.counts.clear();
        let generation = scene.generation;
        scene.tracks.retain(|_, track| {
            Rc::strong_count(track) > 1 || track.visible.get() || track.seen.get() + 1 >= generation
        });
    }

    pub(crate) fn observe(&self, reduced: bool, enabled: bool, viewport: [f32; 2]) {
        self.begin_view();
        let reduced_changed = self.reduced.replace(reduced) != reduced;
        self.enabled.set(enabled);
        self.viewport.set(viewport);
        if reduced_changed {
            let mut scene = self.scene.borrow_mut();
            scene.next = None;
            for track in scene.tracks.values() {
                let done = track
                    .done
                    .get()
                    .filter(|start| scene.clock - start < 1.5)
                    .map(|start| scene.clock - start);
                track.publish(
                    frames::sample(
                        scene.clock,
                        track.seed,
                        track.activity.get(),
                        None,
                        (None, false),
                        done,
                        reduced,
                    ),
                    scene.clock,
                );
            }
        }
    }

    pub(super) fn track(
        &self,
        identity: &str,
        seed: &str,
        size: f32,
        activity: Activity,
        follow: bool,
    ) -> Rc<Track> {
        let mut scene = self.scene.borrow_mut();
        let now = scene.clock;
        let generation = scene.generation;
        let mut key = format!("{identity}:1");
        // Most faces (including historical messages) occur only once in a view.
        // Allocate an occurrence counter only when two live trees need the same face.
        if scene
            .tracks
            .get(&key)
            .is_some_and(|t| t.seen.get() == generation)
        {
            let count = scene.counts.entry(identity.into()).or_insert(1);
            *count += 1;
            key = format!("{identity}:{}", *count);
        }
        let previous = scene.tracks.get(&key).cloned();
        let existed = previous.is_some();
        let track = previous.unwrap_or_else(|| {
            // Virtual rows remount without begin_view. The mounted element owns a
            // strong reference, including in detached windows. Reap expired rows
            // in batches rather than visiting the whole registry on every scroll.
            if scene.serial.is_multiple_of(32) {
                scene
                    .tracks
                    .retain(|_, t| Rc::strong_count(t) > 1 || t.seen.get() != generation);
            }
            scene.serial += 1;
            let track = Rc::new(Track::new(
                format!("character-{}", scene.serial),
                size,
                seed,
                activity,
                follow,
                generation,
            ));
            scene.tracks.insert(key, track.clone());
            track
        });
        track.seen.set(generation);
        let old = track.activity.replace(activity);
        if track.busy.replace(activity.busy) && !activity.busy {
            track.done.set(Some(now));
        }
        let done = track
            .done
            .get()
            .filter(|start| now - start < 1.5)
            .map(|start| now - start);
        if !existed || old != activity {
            let p = frames::sample(
                now,
                track.seed,
                activity,
                None,
                (None, false),
                done,
                self.reduced.get() || !self.enabled.get(),
            );
            track.publish(p, now);
        }
        track
    }

    pub(crate) fn pointer(&self, position: Option<[f32; 2]>, pressed: bool) {
        let mut scene = self.scene.borrow_mut();
        scene.pointer = position.filter(|p| p.iter().all(|v| v.is_finite()));
        scene.pressed = pressed;
        if scene.pointer.is_none() {
            for track in scene.tracks.values() {
                track.control_hover.set(None);
            }
        }
        scene.next = None;
    }

    pub(crate) fn pressed(&self, pressed: bool) {
        let mut scene = self.scene.borrow_mut();
        if scene.pressed != pressed {
            scene.pressed = pressed;
            scene.next = None;
        }
    }

    pub(crate) fn hover_control(&self, control: &str, inside: bool) {
        let mut scene = self.scene.borrow_mut();
        let suffix = format!(":{control}");
        for (key, track) in &scene.tracks {
            if key
                .rsplit_once(':')
                .is_some_and(|(identity, _)| identity.ends_with(&suffix))
            {
                track.control_hover.set(Some(inside));
            }
        }
        scene.next = None;
    }

    #[cfg(test)]
    fn poke_control(&self, control: &str) {
        let mut scene = self.scene.borrow_mut();
        let now = scene.clock;
        let suffix = format!(":{control}");
        for (key, track) in &scene.tracks {
            if key
                .rsplit_once(':')
                .is_some_and(|(identity, _)| identity.ends_with(&suffix))
            {
                track.poke.set(Some(now));
            }
        }
        scene.next = None;
    }

    pub(super) fn still(&self) -> bool {
        self.reduced.get() || !self.enabled.get()
    }

    pub(crate) fn arrive(&self, bot: Value) {
        let mut scene = self.scene.borrow_mut();
        let start = scene.clock;
        scene.arrival = Some(Arrival {
            bot,
            offset: Live::new([0.0; 2]),
            canvas: Rc::new(Cell::new([0.0; 2])),
            painter: Rc::new(RefCell::new(None)),
            start,
        });
        scene.next = None;
    }

    pub(super) fn arrival(&self) -> Option<Arrival> {
        self.scene.borrow().arrival.clone()
    }

    #[cfg(test)]
    pub(super) fn poll(&self, wall: f64, visible: bool, tx: &mut Tx) -> bool {
        self.poll_with_focus(wall, visible, true, tx)
    }

    pub(super) fn poll_with_focus(
        &self,
        wall: f64,
        visible: bool,
        focused: bool,
        tx: &mut Tx,
    ) -> bool {
        let (changed, wake) = self.poll_with_wake_focus(wall, visible, focused, tx);
        if let Some(delay) = wake {
            tx.wake_after(delay);
        }
        changed
    }

    #[cfg(test)]
    fn poll_with_wake(&self, wall: f64, visible: bool, tx: &mut Tx) -> (bool, Option<Duration>) {
        self.poll_with_wake_focus(wall, visible, true, tx)
    }

    fn poll_with_wake_focus(
        &self,
        wall: f64,
        visible: bool,
        focused: bool,
        tx: &mut Tx,
    ) -> (bool, Option<Duration>) {
        if !wall.is_finite() {
            return (false, None);
        }
        let mut scene = self.scene.borrow_mut();
        let dt = scene
            .wall
            .replace(wall)
            .map_or(0.0, |last| (wall - last).max(0.0));
        if !visible {
            scene.visible = false;
            scene.pointer = None;
            scene.pressed = false;
            scene.next = None;
            scene.looked = None;
            for track in scene.tracks.values() {
                track.control_hover.set(None);
                track.hover.set(None);
                track.poke.set(None);
            }
            return (false, None);
        }
        if scene.visible {
            scene.clock += dt;
        }
        scene.visible = true;
        if let Some(next) = scene.next
            && scene.clock + 1e-8 < next
        {
            return (
                false,
                Some(Duration::from_secs_f64((next - scene.clock).max(0.0))),
            );
        }
        let now = scene.clock;
        let look = scene.looked.is_none_or(|at| now - at >= LOOK - 1e-6);
        if look {
            scene.looked = Some(now);
        }
        let viewport = self.viewport.get();
        let reduced = self.reduced.get() || !self.enabled.get();
        let mut changed = false;
        let mut alive = 0;
        let mut fast = false;
        for track in scene.tracks.values() {
            let bounds = track.bounds.get();
            let on_screen = bounds[2] > 0.0
                && bounds[3] > 0.0
                && bounds[0] < viewport[0]
                && bounds[1] < viewport[1]
                && bounds[0] + bounds[2] > 0.0
                && bounds[1] + bounds[3] > 0.0;
            if !on_screen {
                track.visible.set(false);
                continue;
            }
            // Actual last-presented picking also applies every ancestor's clipping/opacity.
            // It needs no extra observer or maintained copy of the layout tree.
            let measured = track.clone();
            if look {
                tx.element_at_in_with::<State>(
                    track.key.clone(),
                    bounds[0] + bounds[2] / 2.0,
                    bounds[1] + bounds[3] / 2.0,
                    Pick::new(),
                    move |_, picked, tx| {
                        let visible = picked.is_some();
                        if measured.visible.replace(visible) != visible && visible {
                            tx.wake_after(Duration::ZERO);
                        }
                        tx.live_only();
                    },
                );
            }
            if !track.visible.get() {
                continue;
            }
            alive += 1;
            let hovered = track.control_hover.get().unwrap_or_else(|| {
                scene.pointer.is_some_and(|p| {
                    p[0] >= bounds[0]
                        && p[0] <= bounds[0] + bounds[2]
                        && p[1] >= bounds[1]
                        && p[1] <= bounds[1] + bounds[3]
                })
            });
            if hovered {
                if track.hover.get().is_none() {
                    track.hover.set(Some(now));
                }
            } else {
                track.hover.set(None);
            }
            let follow = scene
                .pointer
                .filter(|_| track.follow && !track.activity.get().cat)
                .map(|pointer| {
                    let reach = bounds[2].max(bounds[3]).max(160.0);
                    let [dx, dy] = [
                        (pointer[0] - bounds[0] - bounds[2] / 2.0) / reach,
                        (pointer[1] - bounds[1] - bounds[3] * 0.61) / reach,
                    ];
                    let far = dx.hypot(dy);
                    let k = if far > 1e-6 { far.tanh() / far } else { 0.0 };
                    [dx * k * 3.0, dy * k * 2.0]
                });
            let done = track
                .done
                .get()
                .filter(|start| now - start < 1.5)
                .map(|start| now - start);
            let poke = track
                .poke
                .get()
                .filter(|start| now - start < frames::POKE_DURATION)
                .map(|start| now - start);
            if poke.is_none() {
                track.poke.set(None);
            }
            let activity = track.activity.get();
            let mut p = frames::sample(
                now,
                track.seed,
                activity,
                follow,
                (
                    track.hover.get().map(|start| now - start),
                    hovered && scene.pressed,
                ),
                done,
                reduced,
            );
            if let Some(elapsed) = poke {
                frames::apply_poke(&mut p, activity, elapsed, reduced);
            }
            changed |= track.publish(p, now);
            fast |= activity.busy
                || activity.waiting
                || activity.thinking
                || hovered
                || done.is_some()
                || poke.is_some();
        }
        if scene
            .arrival
            .as_ref()
            .is_some_and(|arrival| now - arrival.start >= 4.2)
        {
            scene.arrival = None;
            changed = true;
        }
        if let Some(arrival) = &scene.arrival {
            let elapsed = now - arrival.start;
            let [width, height] = arrival.canvas.get();
            let x = if reduced {
                0.0
            } else if elapsed < 0.2 {
                -0.6 * width
            } else if elapsed < 0.9 {
                let t =
                    rune::Easing::cubic(0.76, 0.0, 0.25, 0.97).eval(((elapsed - 0.2) / 0.7) as f32);
                width * (-0.6 + 0.46 * t)
            } else if elapsed < 1.2 {
                -0.14 * width
            } else if elapsed < 1.9 {
                let t =
                    rune::Easing::cubic(0.76, 0.0, 0.25, 0.97).eval(((elapsed - 1.2) / 0.7) as f32);
                width * (-0.14 + 0.14 * t)
            } else if elapsed < 2.6 {
                0.0
            } else {
                rune::Easing::EASE_IN_OUT.eval(((elapsed - 2.6) / 1.5).clamp(0.0, 1.0) as f32)
                    * width
                    * 0.6
            };
            arrival.offset.set([x, 0.0]);
            let left = width / 2.0 - 60.0 + x;
            if width > 0.0
                && height > 0.0
                && left + 120.0 + super::arrival::PAD > 0.0
                && left - super::arrival::PAD < width
                && let Some(painter) = arrival.painter.borrow_mut().as_mut()
            {
                painter.sample(elapsed, reduced);
            }
            fast = true;
        }
        tx.trace_channel("characters-visible", "level", alive as f32);
        let wake = if (!reduced && alive > 0 && (focused || fast)) || scene.arrival.is_some() {
            let delay = if reduced {
                Duration::from_secs_f64(4.2 - scene.arrival.as_ref().map_or(0.0, |a| now - a.start))
            } else {
                let fps = if !focused {
                    10.0
                } else if fast {
                    60.0
                } else {
                    15.0
                };
                Duration::from_secs_f64(1.0 / fps)
            };
            scene.next = Some(now + delay.as_secs_f64());
            Some(delay)
        } else {
            scene.next = None;
            None
        };
        (changed, wake)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Cx, El, Env, Runtime, el};
    use serde_json::json;
    use std::sync::Arc;

    fn view(s: &State, cx: &mut Cx<State>) -> El {
        crate::art::observe(s, cx.is_reduced_motion(), [400.0, 240.0]);
        el().size(400.0, 240.0)
            .child(
                el().key("clip")
                    .size(80.0, 80.0)
                    .clip_rounded(0.0)
                    .child(crate::art::avatar(s, &s.bots[0], 56.0, false).absolute(100.0, 0.0)),
            )
            .child(
                el().key("existing-action")
                    .size(56.0, 56.0)
                    .absolute(180.0, 80.0)
                    .on_press(|s: &mut State| s.status = "clicked".into())
                    .child(crate::art::avatar(s, &s.bots[1], 56.0, false)),
            )
    }

    fn runtime() -> Runtime<State> {
        let s = State {
            fixture: true,
            boot: json!({"_rune_fixture_animation":true}),
            bots: vec![
                json!({"id":"clipped","name":"Clipped"}),
                json!({"id":"shown","name":"Shown"}),
            ],
            images: Some(rune::ImageCache::new(Arc::new(|| {}))),
            ..State::default()
        };
        let mut rt = Runtime::new(s, view, (400.0, 240.0), Env::new(false, 1.0));
        for _ in 0..4 {
            rt.frame(0.0);
        }
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    fn step(rt: &mut Runtime<State>, now: f64, visible: bool) {
        rt.update_if(|s, tx| s.characters.poll(now, visible, tx));
        rt.frame(1.0 / 60.0);
    }

    fn track(rt: &Runtime<State>, id: &str) -> Rc<Track> {
        rt.state
            .characters
            .scene
            .borrow()
            .tracks
            .iter()
            .find(|(key, _)| key.starts_with(&format!("{id}:")))
            .unwrap()
            .1
            .clone()
    }

    #[test]
    fn virtual_rows_release_faces_without_rebuilding_the_workbench() {
        let characters = Characters::default();
        characters.begin_view();
        let face = |id: &str| characters.track(id, "bot", 20.0, Activity::default(), false);
        let pinned = face("pinned");
        let second = face("pinned");
        assert_ne!(pinned.key, second.key);
        for i in 0..512 {
            drop(face(&format!("message:{i}")));
        }
        let scene = characters.scene.borrow();
        assert!(scene.tracks.len() <= 34);
        assert_eq!(scene.counts.len(), 1);
        drop(scene);
        characters.begin_view();
        assert!(Rc::ptr_eq(&pinned, &face("pinned")));
        assert!(Rc::ptr_eq(&second, &face("pinned")));
    }

    #[test]
    fn picker_faces_keep_the_chosen_angle_for_the_whole_idle_cycle() {
        use crate::view::bot_avatar::{HIDDEN, SHAPES};
        let s = State::default();
        for &(shape, _) in SHAPES.iter().chain(HIDDEN) {
            let bot = json!({"avatar_shape":shape, "avatar_angle":-20});
            let _face = crate::art::picker_avatar(&s, &bot, 48.5, false, false);
        }
        let scene = s.characters.scene.borrow();
        assert_eq!(scene.tracks.len(), SHAPES.len() + HIDDEN.len());
        for (key, track) in &scene.tracks {
            let activity = track.activity.get();
            assert!(activity.blink);
            for tick in 0..64 * 15 {
                let t = tick as f64 / 15.;
                let pose =
                    frames::sample(t, track.seed, activity, None, (None, false), None, false);
                assert_eq!(pose.turn, 0., "{key} at {t}s");
            }
        }
    }

    #[test]
    fn visible_character_count_records_through_the_actual_motion_trace() {
        let mut rt = runtime();
        let (trace, recorded) = rune_motion::MotionTrace::in_memory(&rune_motion::TraceHeader {
            launch: "characters-test".into(),
            width: 400.0,
            height: 240.0,
            hz: 60.0,
            scale: 1.0,
        });
        rt.set_trace(Some(trace));
        assert!(rt.tracing());
        for frame in 0..4 {
            step(&mut rt, frame as f64 / 60.0, true);
        }
        rt.take_trace().unwrap().flush().unwrap();
        let lines: Vec<Value> = recorded
            .contents()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert!(
            lines
                .iter()
                .flat_map(|line| line["cm"].as_array().into_iter().flatten())
                .any(
                    |channel| channel["name"] == "characters-visible" && channel["kind"] == "level"
                )
        );
    }

    #[test]
    fn faces_at_rest_rebuild_the_view_a_few_times_a_second_not_on_every_tick() {
        let mut rt = runtime();
        // `observe` runs once per view build.
        let views = |rt: &Runtime<State>| rt.state.characters.scene.borrow().generation;
        step(&mut rt, 0.0, true);
        let before = views(&rt);
        for frame in 1..=120 {
            step(&mut rt, frame as f64 / 60.0, true);
        }
        let built = views(&rt) - before;
        // Two seconds: eight looks plus what an idle face turns. Looking on every tick was 30.
        assert!(built <= 16, "{built} view builds in two seconds");
        assert!(track(&rt, "shown").visible.get());
    }

    #[test]
    fn real_clipping_hidden_windows_and_reduced_motion_stop_character_sampling() {
        let mut rt = runtime();
        let clipped = track(&rt, "clipped");
        let shown = track(&rt, "shown");
        let clipped_before = clipped.body.get();
        for frame in 0..120 {
            step(&mut rt, frame as f64 / 60.0, true);
        }
        assert!(!clipped.visible.get());
        assert!(shown.visible.get());
        assert_eq!(clipped.body.get(), clipped_before);
        let before = shown.body.get();
        let clock = rt.state.characters.scene.borrow().clock;
        step(&mut rt, 20.0, false);
        assert_eq!(shown.body.get(), before);
        assert_eq!(rt.state.characters.scene.borrow().clock, clock);
        assert!(rt.state.characters.scene.borrow().next.is_none());
        step(&mut rt, 21.0, true);
        assert_eq!(rt.state.characters.scene.borrow().clock, clock);
        rt.set_system_reduced_motion(true);
        rt.frame(0.0);
        step(&mut rt, 22.0, true);
        assert_eq!(shown.body.get()[2..], [shown.size, shown.size]);
        assert!(rt.state.characters.scene.borrow().next.is_none());
    }

    #[test]
    fn character_motion_reuses_original_image_parts_and_never_takes_a_parent_click() {
        let mut rt = runtime();
        let images = rt.state.artwork.borrow().len();
        assert!(images > 0);
        for frame in 0..180 {
            step(&mut rt, frame as f64 / 30.0, true);
        }
        assert_eq!(
            rt.state.artwork.borrow().len(),
            images,
            "animation must not rasterize frame SVGs"
        );
        let (x, y) = rt.find("existing-action").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.status, "clicked");
    }

    #[test]
    fn parent_hover_reaches_the_entire_row_without_animating_another_copy_of_the_bot() {
        fn view(s: &State, cx: &mut Cx<State>) -> El {
            crate::art::observe(s, cx.is_reduced_motion(), [400.0, 240.0]);
            el().size(400.0, 240.0)
                .on_pointer_move_local(|s: &mut State, p, tx| {
                    crate::art::pointer(s, Some([p.window_x, p.window_y]), false);
                    tx.live_only();
                })
                .child(
                    el().key("wide-row")
                        .size(240.0, 56.0)
                        .absolute(10.0, 10.0)
                        .on_hover_change(|s: &mut State, inside, tx| {
                            crate::art::hover_control(s, "sidebar:bot:56", inside);
                            tx.live_only();
                        })
                        .on_press(|s: &mut State| s.status = "row clicked".into())
                        .child(crate::art::sidebar_avatar(s, &s.bots[0], 56.0, false)),
                )
                .child(
                    crate::art::avatar(s, &s.bots[0], 56.0, false)
                        .key("other-copy")
                        .absolute(300.0, 10.0),
                )
        }
        let s = State {
            fixture: true,
            boot: json!({"_rune_fixture_animation":true}),
            bots: vec![json!({"id":"bot","name":"Robot"})],
            ..State::default()
        };
        let mut rt = Runtime::new(s, view, (400.0, 240.0), Env::new(false, 1.0));
        for _ in 0..4 {
            rt.frame(0.0);
        }
        let rect = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("wide-row"))
            .unwrap()
            .rect;
        rt.pointer_move(220.0, 30.0);
        rt.frame(0.0);
        for frame in 0..40 {
            step(&mut rt, frame as f64 / 60.0, true);
        }
        let scene = rt.state.characters.scene.borrow();
        let row = scene
            .tracks
            .iter()
            .find(|(key, _)| key.contains(":sidebar:bot:56:"))
            .unwrap()
            .1;
        let other = scene
            .tracks
            .iter()
            .find(|(key, _)| key.contains(":ui:"))
            .unwrap()
            .1;
        assert_eq!(row.glad_opacity.get(), 1.0);
        assert_eq!(other.glad_opacity.get(), 0.0);
        drop(scene);
        assert_eq!(
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("wide-row"))
                .unwrap()
                .rect,
            rect
        );
        rt.pointer_down(220.0, 30.0);
        rt.pointer_up(220.0, 30.0);
        rt.frame(0.0);
        assert_eq!(rt.state.status, "row clicked");
    }

    #[test]
    fn busy_completion_cheers_once_and_a_press_only_affects_the_hovered_face() {
        let characters = Characters::default();
        characters.observe(false, true, [400.0, 240.0]);
        let activity = Activity {
            busy: true,
            idle: true,
            blink: true,
            ..Default::default()
        };
        let face = characters.track("bot", "Bot", 56.0, activity, true);
        face.bounds.set([10.0, 10.0, 56.0, 56.0]);
        face.visible.set(true);
        characters.poll(0.0, true, &mut Tx::default());
        characters.poll(0.5, true, &mut Tx::default());
        characters.observe(false, true, [400.0, 240.0]);
        let face = characters.track(
            "bot",
            "Bot",
            56.0,
            Activity {
                busy: false,
                ..activity
            },
            true,
        );
        let done = face.done.get().unwrap();
        characters.observe(false, true, [400.0, 240.0]);
        characters.track(
            "bot",
            "Bot",
            56.0,
            Activity {
                busy: false,
                ..activity
            },
            true,
        );
        assert_eq!(face.done.get(), Some(done));
        characters.pointer(Some([30.0, 30.0]), true);
        characters.poll(0.6, true, &mut Tx::default());
        assert!(face.eyes[0].get()[3] > 8.0);
        characters.pointer(None, true);
        characters.poll(0.7, true, &mut Tx::default());
        assert!(face.eyes[0].get()[3] < 8.0);
        characters.poll(0.8, false, &mut Tx::default());
        assert!(!characters.scene.borrow().pressed);
    }

    #[test]
    fn arrival_can_build_its_avatar_without_a_nested_borrow_and_expires_once() {
        let s = State::default();
        s.characters.observe(false, true, [600.0, 400.0]);
        s.characters
            .arrive(json!({"id":"cat","special":"cat","avatar_shape":"shape_13"}));
        assert!(crate::art::cat_arrival(&s, 600.0, 400.0).is_some());
        s.characters.poll(0.0, true, &mut Tx::default());
        s.characters.poll(4.3, true, &mut Tx::default());
        assert!(crate::art::cat_arrival(&s, 600.0, 400.0).is_none());
    }

    #[test]
    fn poll_in_rearms_wake_on_early_wakeup_and_stops_on_hide_and_reduced_motion() {
        let mut rt = runtime();
        for i in 0..4 {
            step(&mut rt, i as f64 * 0.05, true);
        }
        let shown = track(&rt, "shown");
        assert!(shown.visible.get());

        // Visible poll schedules a wakeup in the future.
        let (_, wake1) = rt
            .state
            .characters
            .poll_with_wake(1.0, true, &mut Tx::default());
        let wake1 = wake1.expect("visible animation must schedule a wakeup");
        assert!(wake1 > Duration::from_millis(5), "{wake1:?}");

        // An early wakeup before `scene.next` must re-arm the remaining delay so overlays never freeze.
        let (changed, early_wake) =
            rt.state
                .characters
                .poll_with_wake(1.005, true, &mut Tx::default());
        assert!(!changed);
        let early_wake = early_wake.expect("early wakeup must re-arm wake_after");
        assert!(
            early_wake > Duration::ZERO && early_wake <= wake1,
            "early_wake={early_wake:?} wake1={wake1:?}"
        );

        // Hiding clears hover/poke state and stops scheduling wakeups.
        rt.state.characters.hover_control("ui", true);
        rt.state.characters.poke_control("ui");
        let (changed, hidden_wake) =
            rt.state
                .characters
                .poll_with_wake(1.05, false, &mut Tx::default());
        assert!(!changed);
        assert!(hidden_wake.is_none());
        assert!(shown.control_hover.get().is_none());
        assert!(shown.hover.get().is_none());
        assert!(shown.poke.get().is_none());

        // Reduced motion stops scheduling wakeups when visible with no arrival.
        rt.state.characters.observe(true, true, [400.0, 240.0]);
        let (_, reduced_wake) = rt
            .state
            .characters
            .poll_with_wake(1.10, true, &mut Tx::default());
        assert!(reduced_wake.is_none());
    }

    #[test]
    fn pointer_none_clears_control_hover_so_blur_never_sticks_at_60fps() {
        let mut rt = runtime();
        for i in 0..4 {
            step(&mut rt, i as f64 * 0.05, true);
        }
        let shown = track(&rt, "shown");
        assert!(shown.visible.get());

        rt.state.characters.hover_control("ui", true);
        let (_, hover_wake) = rt
            .state
            .characters
            .poll_with_wake(1.0, true, &mut Tx::default());
        assert!(shown.hover.get().is_some());
        assert!(
            hover_wake.is_some_and(|d| d <= Duration::from_millis(25)),
            "hovered avatar should poll at 60fps: {hover_wake:?}"
        );

        // Window blur / pointer leave calls pointer(None, false) and must clear control_hover.
        rt.state.characters.pointer(None, false);
        assert!(shown.control_hover.get().is_none());
        rt.state
            .characters
            .poll_with_wake(1.2, true, &mut Tx::default());
        assert!(shown.hover.get().is_none());
    }

    /// Over random poses: everything a face shows is set live from the pose it is given,
    /// and the view runs again only when it falls asleep or wakes.
    mod publish_properties {
        use super::*;
        use proptest::prelude::*;

        fn pose() -> impl Strategy<Value = Pose> {
            let pair = || [-2.0f32..2.0, -2.0f32..2.0];
            (
                (
                    pair(),
                    -4.0f32..4.0,
                    [0.5f32..1.5, 0.5f32..1.5],
                    -30.0f32..30.0,
                    -30.0f32..30.0,
                ),
                (
                    -4.0f32..4.0,
                    [pair(), pair()],
                    0.0f32..1.0,
                    0.0f32..1.0,
                    0.5f32..1.5,
                ),
                (pair(), 0.5f32..1.5, prop::bool::weighted(0.3)),
            )
                .prop_map(
                    |(
                        (gaze, y, scale, turn, sway),
                        (float, eyes, eyes_opacity, glad, glad_scale),
                        (ears, ear_scale, zzz),
                    )| Pose {
                        gaze,
                        y,
                        scale,
                        turn,
                        sway,
                        float,
                        eyes,
                        eyes_opacity,
                        glad,
                        glad_scale,
                        ears,
                        ear_scale,
                        zzz,
                    },
                )
        }

        fn shown(t: &Track) -> Vec<f32> {
            let mut all = vec![];
            for four in [&t.body, &t.gear, &t.glad]
                .into_iter()
                .chain(&t.eyes)
                .chain(&t.ears)
            {
                all.extend(four.get());
            }
            for two in [
                &t.body_offset,
                &t.gear_offset,
                &t.glad_offset,
                &t.face,
                &t.gaze,
                &t.float,
            ]
            .into_iter()
            .chain(&t.eye_offsets)
            .chain(&t.ear_offsets)
            .chain(t.zzz.iter().map(|(offset, _)| offset))
            {
                all.extend(two.get());
            }
            for one in [&t.eyes_opacity, &t.glad_opacity, &t.turn, &t.sway]
                .into_iter()
                .chain(&t.ear_turn)
                .chain(t.zzz.iter().map(|(_, opacity)| opacity))
            {
                all.push(one.get());
            }
            all
        }

        fn track(cat: bool) -> Track {
            let activity = Activity {
                cat,
                ..Activity::default()
            };
            Track::new("a:1".into(), 56.0, "a", activity, false, 0)
        }

        proptest! {
            #[test]
            fn a_face_runs_the_view_only_to_sleep_or_wake_and_shows_only_its_latest_pose(
                poses in prop::collection::vec((pose(), 0.0f64..100.0), 1..24),
                cat in any::<bool>(),
            ) {
                let t = track(cat);
                let mut asleep = false;
                for (p, now) in &poses {
                    let ran = t.publish(*p, *now);
                    prop_assert_eq!(ran, p.zzz != asleep);
                    asleep = p.zzz;
                }
                // Whatever came before, the face shows what a fresh one shows for the last pose.
                let (last, now) = poses.last().unwrap();
                let fresh = track(cat);
                fresh.publish(*last, *now);
                prop_assert_eq!(shown(&t), shown(&fresh));
            }
        }
    }

    #[test]
    fn unfocused_idle_avatars_stop_rearming_frames_while_focused_and_busy_keep_animating() {
        let mut rt = runtime();
        step(&mut rt, 0.0, true);
        step(&mut rt, 0.2, true);
        let (_, wake_focused_idle) =
            rt.state
                .characters
                .poll_with_wake_focus(0.4, true, true, &mut Tx::default());
        assert!(
            wake_focused_idle.is_some(),
            "focused idle avatars should schedule ambient animation"
        );
        let (_, wake_unfocused_idle) =
            rt.state
                .characters
                .poll_with_wake_focus(0.6, true, false, &mut Tx::default());
        assert_eq!(
            wake_unfocused_idle, None,
            "unfocused idle avatars must not spin a continuous 15 FPS wake loop"
        );
        // Mark the visible bot busy: unfocused active animation should still run, throttled to 10 FPS.
        track(&rt, "shown").activity.set(Activity {
            busy: true,
            idle: true,
            blink: true,
            ..Default::default()
        });
        let (_, wake_unfocused_busy) =
            rt.state
                .characters
                .poll_with_wake_focus(0.8, true, false, &mut Tx::default());
        assert_eq!(
            wake_unfocused_busy,
            Some(Duration::from_secs_f64(0.1)),
            "unfocused busy avatar should throttle to 10 FPS"
        );
    }
}
