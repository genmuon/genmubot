//! Native controls for the workbench's bundled BotFace artwork.
use crate::theme::FocusHalo as _;
use crate::{
    art::portraits,
    model::State,
    theme::{font, parse, tr},
};
use rune::{El, Live, TextEdit, col, el, row, text};
use rune_kit::{Kit, TextInput};
use serde_json::{Map, Value, json};
use std::{fmt::Write, sync::Arc};

pub(crate) const SHAPES: &[(&str, &str)] = &[
    ("shape_05", "经典"),
    ("shape_01", "国王"),
    ("shape_02", "魔法师"),
    ("shape_03", "厨师"),
    ("shape_04", "歌手"),
    ("shape_06", "发芽"),
    ("shape_07", "恶魔"),
    ("shape_08", "工程师"),
    ("shape_09", "小黄鸭"),
    ("shape_10", "爱心"),
    ("shape_11", "草莓"),
    ("shape_12", "画家"),
    ("shape_14", "天使"),
    ("shape_17", "牛仔"),
    ("shape_18", "派对"),
    ("shape_19", "圣诞"),
    ("shape_20", "学士"),
    ("shape_21", "渔夫帽"),
    ("shape_22", "青蛙"),
    ("shape_23", "维京"),
    ("shape_24", "水手"),
    ("shape_25", "蘑菇"),
    ("shape_26", "花环"),
    ("shape_27", "土耳其帽"),
    ("shape_28", "南瓜"),
    ("shape_29", "蝴蝶结"),
    ("shape_30", "冰淇淋"),
];
/// Looks the dice lands on now and then. A redeem code gives one for keeps, as `avatar:<shape>`.
pub(crate) const HIDDEN: &[(&str, &str)] = &[("shape_15", "海盗"), ("shape_16", "星空礼帽")];

/// A hidden look's name, for whoever was given it.
pub fn hidden_name(shape: &str) -> Option<&'static str> {
    HIDDEN
        .iter()
        .find(|(hidden, _)| *hidden == shape)
        .map(|(_, name)| *name)
}

fn kept(s: &State, shape: &str) -> bool {
    crate::view::quota::owns(s, &format!("avatar:{shape}"))
}

const SWATCHES: &[(&str, &str)] = &[
    ("", "默认颜色"),
    ("#6f50f2", "鸢尾"),
    ("#2f7bf6", "天蓝"),
    ("#12b5a6", "青绿"),
    ("#36b37e", "松绿"),
    ("#f2b705", "琥珀"),
    ("#f5822a", "橙"),
    ("#ef4765", "玫红"),
    ("#e255b5", "粉"),
    ("#7a8699", "石板"),
];

/// Plain is the vector drawing; glass and felt are pictures of each part (art/material.rs).
/// The Meme style is one of `art::MEMES`, kept in the same field.
const MATERIALS: &[(&str, &str)] = &[("", "普通"), ("glass", "玻璃"), ("felt", "毛绒")];

pub struct Look {
    shape: String,
    pub angle: i64,
    material: String,
    body: TextEdit,
    face: TextEdit,
    asking: bool,
    burst: Option<Burst>,
    before_edit: Option<Value>,
}

impl Look {
    pub(crate) fn has_active_preedit(&self) -> bool {
        self.body.preedit().is_some() || self.face.preedit().is_some()
    }
}

/// A Bot about to be made starts on a random everyday hat and colour, rolled afresh each time.
impl Default for Look {
    fn default() -> Self {
        Self::from_bot(&random_look())
    }
}

impl Look {
    pub fn from_bot(bot: &Value) -> Self {
        Self {
            shape: bot["avatar_shape"].as_str().unwrap_or("shape_05").into(),
            angle: bot["avatar_angle"].as_i64().unwrap_or(-20).clamp(-45, 45),
            material: bot["avatar_material"]
                .as_str()
                .filter(|material| {
                    MATERIALS.iter().any(|(known, _)| known == material)
                        || crate::art::MEMES.iter().any(|(meme, ..)| meme == material)
                        || portraits::selection(material).is_some()
                })
                .unwrap_or_default()
                .into(),
            body: TextEdit::new(bot["avatar_body"].as_str().unwrap_or_default()),
            face: TextEdit::new(bot["avatar_face"].as_str().unwrap_or_default()),
            asking: false,
            burst: None,
            before_edit: None,
        }
    }

    pub(crate) fn editing(&self) -> bool {
        self.before_edit.is_some()
    }

    pub(crate) fn begin_edit(&mut self) {
        self.before_edit = Some(self.preview("🤖"));
    }

    pub(crate) fn finish_edit(&mut self) {
        self.before_edit = None;
    }

    pub(crate) fn cancel_edit(&mut self) {
        if let Some(before) = self.before_edit.take() {
            *self = Self::from_bot(&before);
        }
    }

    pub(crate) fn meme(&self) -> bool {
        crate::art::MEMES
            .iter()
            .any(|(meme, ..)| *meme == self.material)
    }

    fn rare(&self) -> bool {
        hidden_name(&self.shape).is_some()
    }

    fn apply_roll(&mut self, random: [f64; 4]) {
        self.shape = if random[0] < 0.01 {
            "shape_16"
        } else if random[0] < 0.06 {
            "shape_15"
        } else {
            SHAPES[(random[1] * SHAPES.len() as f64) as usize].0
        }
        .into();
        self.body
            .replace_text(SWATCHES[(random[2] * SWATCHES.len() as f64) as usize].0);
        self.face
            .replace_text(SWATCHES[(random[3] * SWATCHES.len() as f64) as usize].0);
        self.asking = false;
        if self.rare() {
            self.burst = Some(Burst::new(self.shape == "shape_16"));
        }
    }

    pub(crate) fn asking(&self) -> bool {
        self.asking
    }

    pub(crate) fn dismiss_asking(&mut self) {
        self.asking = false;
    }

    fn non_robot(&self) -> bool {
        self.meme() || portraits::selection(&self.material).is_some()
    }

    pub fn valid(&self) -> bool {
        self.non_robot() || (valid_tint(&self.body.text) && valid_tint(&self.face.text))
    }

    pub fn changes(&self, saved: &Value) -> Map<String, Value> {
        let old = Self::from_bot(saved);
        let non_robot = self.non_robot();
        let mut fields = vec![
            ("avatar_shape", json!(self.shape), json!(old.shape)),
            ("avatar_angle", json!(self.angle), json!(old.angle)),
            ("avatar_material", json!(self.material), json!(old.material)),
        ];
        if !non_robot {
            fields.push((
                "avatar_body",
                json!(self.body.text.trim()),
                json!(old.body.text),
            ));
            fields.push((
                "avatar_face",
                json!(self.face.text.trim()),
                json!(old.face.text),
            ));
        }
        fields
            .into_iter()
            .filter_map(|(key, value, saved)| (value != saved).then_some((key.into(), value)))
            .collect()
    }

    pub(crate) fn preview(&self, emoji: &str) -> Value {
        json!({"avatar_emoji":emoji,"avatar_shape":self.shape,"avatar_angle":self.angle,"avatar_material":self.material,
               "avatar_body":self.body.text.trim(),"avatar_face":self.face.text.trim()})
    }
}

/// A look the avatar dice could land on, minus the hidden ones; the face keeps its paper.
pub(crate) fn random_look() -> Value {
    let mut bytes = [0_u8; 2];
    let _ = getrandom::fill(&mut bytes);
    json!({"avatar_shape": SHAPES[usize::from(bytes[0]) % SHAPES.len()].0,
           "avatar_body": SWATCHES[usize::from(bytes[1]) % SWATCHES.len()].0})
}

pub(crate) fn clear_custom_flags(s: &mut State) {
    s.edits.remove("bot-avatar-body-custom");
    s.edits.remove("bot-avatar-face-custom");
}

pub(crate) fn roll(s: &mut State, edit: fn(&mut State) -> &mut Look, use_robot: fn(&mut State)) {
    let mut bytes = [0_u8; 32];
    if getrandom::fill(&mut bytes).is_err() {
        s.error = Some(tr("无法随机生成头像，请重试。"));
        return;
    }
    let random = std::array::from_fn(|index| {
        let value = u64::from_le_bytes(bytes[index * 8..index * 8 + 8].try_into().unwrap());
        (value >> 11) as f64 / ((1_u64 << 53) as f64)
    });
    edit(s).apply_roll(random);
    clear_custom_flags(s);
    use_robot(s);
}

const LUCKY: &str = "运气不错！你获得了隐藏版头像！";

fn reroll(
    s: &State,
    k: &Kit,
    disabled: bool,
    edit: fn(&mut State) -> &mut Look,
    use_robot: fn(&mut State),
) -> El {
    super::confirm_dialog::Confirm::ask(
        k,
        (&tr(LUCKY), &tr("确认要更换吗？"), &tr("更换")),
        ("bot-avatar-reroll-cancel", "bot-avatar-reroll-confirm"),
        (false, false, disabled),
    )
    .build(
        s,
        k,
        move |s| edit(s).asking = false,
        move |s| roll(s, edit, use_robot),
    )
}

fn confirmation(
    s: &State,
    k: &Kit,
    look: &Look,
    disabled: bool,
    edit: fn(&mut State) -> &mut Look,
    use_robot: fn(&mut State),
) -> Option<El> {
    if !look.asking {
        return None;
    }
    let dialog = crate::theme::surface(el(), s, k, 7)
        .transition(super::motion::dialog_fade(s))
        .key("bot-avatar-reroll-dialog")
        .role("alertdialog")
        .label(tr(LUCKY))
        .w_full()
        .max_w(340.0)
        .child(reroll(s, k, disabled, edit, use_robot).clip_rounded(crate::theme::corner(s, 7)))
        .modal(true, move |s: &mut State| edit(s).asking = false);
    Some(
        el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .padding(16.0)
            .center()
            .child(crate::theme::shade(
                el().absolute(0.0, 0.0).w_full().h_full().a11y_hidden(),
                s,
                k,
            ))
            .child(dialog),
    )
}

struct Particle {
    offset: Live<[f32; 2]>,
    opacity: Live<f32>,
    scale: Live<f32>,
    rotation: f32,
}

struct Burst {
    legendary: bool,
    epoch: Option<f64>,
    particles: Vec<Particle>,
    glow_opacity: Live<f32>,
    glow_scale: Live<f32>,
    glow_rotation: f32,
}

impl Burst {
    fn new(legendary: bool) -> Self {
        Self {
            legendary,
            epoch: None,
            particles: (0..if legendary { 18 } else { 10 })
                .map(|_| Particle {
                    offset: Live::new([0.0, 0.0]),
                    opacity: Live::new(0.0),
                    scale: Live::new(1.0),
                    rotation: 0.0,
                })
                .collect(),
            glow_opacity: Live::new(0.0),
            glow_scale: Live::new(0.5),
            glow_rotation: 0.0,
        }
    }

    fn sample(&mut self, now: f64) -> bool {
        let elapsed = (now - *self.epoch.get_or_insert(now)).max(0.0);
        let total = if self.legendary { 2.2 } else { 1.4 };
        if elapsed >= total {
            return false;
        }
        let p = (elapsed / total) as f32;
        let ease = rune::Easing::EASE_OUT;
        let (opacity, scale) = if self.legendary {
            let opacity = if p < 0.2 {
                ease.eval(p / 0.2)
            } else if p < 0.7 {
                1.0 - 0.1 * ease.eval((p - 0.2) / 0.5)
            } else {
                0.9 * (1.0 - ease.eval((p - 0.7) / 0.3))
            };
            (opacity, 0.5 + 0.85 * ease.eval(p))
        } else if p < 0.25 {
            let share = ease.eval(p / 0.25);
            (share, 0.5 + 0.6 * share)
        } else {
            let share = ease.eval((p - 0.25) / 0.75);
            (1.0 - share, 1.1 + 0.2 * share)
        };
        self.glow_opacity.set(opacity);
        self.glow_scale.set(scale);
        self.glow_rotation = if self.legendary {
            420_f32.to_radians() * ease.eval(p)
        } else {
            0.0
        };
        let count = self.particles.len() as f32;
        for (index, particle) in self.particles.iter_mut().enumerate() {
            let (duration, delay, start, distance, apex, easing) = if self.legendary {
                (
                    1.8,
                    0.18,
                    8.0,
                    70.0,
                    0.12,
                    rune::Easing::cubic(0.2, 0.7, 0.3, 1.0),
                )
            } else {
                (1.1, 0.12, 10.0, 52.0, 0.2, ease)
            };
            let delay = if index % 2 == 0 { delay } else { 0.0 };
            let p = ((elapsed - delay) / duration).clamp(0.0, 1.0) as f32;
            let share = easing.eval(p);
            let radius = start + (distance - start) * share;
            let angle = std::f32::consts::TAU * index as f32 / count;
            let opacity = if p < apex {
                easing.eval(p / apex)
            } else {
                1.0 - easing.eval((p - apex) / (1.0 - apex))
            };
            particle
                .offset
                .set([angle.sin() * radius, -angle.cos() * radius]);
            particle.opacity.set(opacity);
            particle.rotation =
                angle + (if self.legendary { 600_f32 } else { 90_f32 }).to_radians() * share;
            particle.scale.set(if self.legendary {
                1.0
            } else {
                0.3 + 0.7 * share
            });
        }
        true
    }

    fn glow(&self, s: &State) -> El {
        let mut glow = el().size(38.0, 38.0).absolute(-2.5, -2.5).a11y_hidden();
        if self.legendary {
            if let Some(cache) = &s.images {
                let mut artwork = s.artwork.borrow_mut();
                let key = "avatar-rainbow-burst".to_owned();
                crate::art::make_room(&mut artwork, &key);
                let image = artwork.entry(key).or_insert_with(|| {
                    cache.svg(
                        Arc::<[u8]>::from(rainbow_glow_svg().into_bytes()),
                        38.0,
                        2.0,
                    )
                });
                glow = glow.pixels_fit(image.pixels(), rune::SurfaceFit::Fit);
            }
        } else {
            let gold = parse("#ffd35a").unwrap();
            glow = glow.radial_gradient(
                [0.5, 0.5],
                std::f32::consts::FRAC_1_SQRT_2,
                [(0.0, gold), (0.35, gold.alpha(0.6)), (0.7, gold.alpha(0.0))],
            );
        }
        glow.live_opacity(&self.glow_opacity)
            .live_scale(&self.glow_scale)
            .rotate(self.glow_rotation)
            .rotate_motion(rune::Spring::NONE)
    }

    fn view(&self) -> El {
        const CONFETTI: [&str; 6] = [
            "#ff6fb5", "#ff9f4a", "#ffd83a", "#3fd68e", "#3fb0ff", "#a070ff",
        ];
        let mut burst = el()
            .key("bot-avatar-burst")
            .size(33.0, 33.0)
            .absolute(0.0, 0.0)
            .a11y_hidden();
        for (index, particle) in self.particles.iter().enumerate() {
            let particle_view = if self.legendary {
                el().size(7.0, 12.0)
                    .radius(crate::theme::radius::XS)
                    .fill(parse(CONFETTI[index % 6]).unwrap())
                    .absolute(13.0, 10.5)
            } else {
                let size = if index % 2 == 0 { 9.0 } else { 14.0 };
                const STAR: rune::Icon = rune::Icon {
                    name: "avatar-roll-star",
                    view: 100.0,
                    body: r#"<path fill="currentColor" d="M50 0L61 39L100 50L61 61L50 100L39 61L0 50L39 39Z"/>"#,
                };
                rune::icon(&STAR, size)
                    .color(parse("#ffbf1f").unwrap())
                    .absolute(16.5 - size / 2.0, 16.5 - size / 2.0)
            };
            burst = burst.child(
                particle_view
                    .rotate(particle.rotation)
                    .rotate_motion(rune::Spring::NONE)
                    .live_offset(&particle.offset)
                    .live_opacity(&particle.opacity)
                    .live_scale(&particle.scale),
            );
        }
        burst
    }
}

pub(crate) fn poll(s: &mut State, now: f64, tx: &mut rune::Tx) -> bool {
    let reduced = s.motion.reduced_motion();
    let active = if s.panel.as_deref() == Some("new-bot") {
        Some(&mut s.new_bot_look)
    } else if s.bot_details.avatar_editing && super::bot_details::showing(s) {
        Some(&mut s.bot_details.avatar_look)
    } else if s.onboarding.active() {
        Some(&mut s.onboarding.look)
    } else {
        None
    };
    let Some(look) = active else {
        return false;
    };
    let Some(burst) = &mut look.burst else {
        return false;
    };
    if reduced || !burst.sample(now) {
        look.burst = None;
        return true;
    }
    if s.fixture || crate::desktop::visible() {
        tx.wake_after(std::time::Duration::from_secs_f64(1.0 / 60.0));
    }
    // Rune has no Live rotation binding. Only this finite burst requests draw-time commits.
    true
}

fn rainbow_glow_svg() -> String {
    // CSS conic-gradient stops, clipped by the original 30–70% radial alpha mask.
    const COLORS: [[u8; 3]; 7] = [
        [255, 143, 199],
        [255, 195, 143],
        [255, 240, 143],
        [159, 240, 193],
        [143, 212, 255],
        [201, 168, 255],
        [255, 143, 199],
    ];
    let mut svg = String::from(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><defs><radialGradient id="fade" r=".70710678"><stop offset=".3" stop-color="white"/><stop offset=".7" stop-color="white" stop-opacity="0"/></radialGradient><mask id="ring"><rect width="100" height="100" fill="url(#fade)"/></mask></defs><g mask="url(#ring)">"#,
    );
    for sector in 0..180 {
        let progress = (sector as f32 + 0.5) / 30.0;
        let stop = progress.floor() as usize;
        let mix = progress.fract();
        let [r, g, b] = std::array::from_fn::<_, 3, _>(|channel| {
            (f32::from(COLORS[stop][channel]) * (1.0 - mix)
                + f32::from(COLORS[stop + 1][channel]) * mix)
                .round() as u8
        });
        let point = |edge: f32| {
            let angle = edge / 180.0 * std::f32::consts::TAU;
            (50.0 + 72.0 * angle.sin(), 50.0 - 72.0 * angle.cos())
        };
        let (x1, y1) = point(sector as f32 - 0.01);
        let (x2, y2) = point(sector as f32 + 1.01);
        let _ = write!(
            svg,
            r##"<path fill="#{r:02x}{g:02x}{b:02x}" d="M50 50L{x1:.3} {y1:.3}L{x2:.3} {y2:.3}Z"/>"##
        );
    }
    svg.push_str("</g></svg>");
    svg
}

pub(crate) enum Choices<'a> {
    Full(&'a str),
    Appearance,
}

pub(crate) struct Dialog<'a> {
    pub look: &'a Look,
    pub choices: Choices<'a>,
    pub disabled: bool,
    pub edit: fn(&mut State) -> &mut Look,
    pub use_robot: fn(&mut State),
    pub close: fn(&mut State),
    pub buttons: [El; 2],
    pub error: Option<&'a str>,
}

impl Dialog<'_> {
    /// The picker in the place of the page that opened it, and its own question in its place.
    pub(crate) fn in_place(self, s: &State, k: &Kit) -> super::panels::Question {
        let (look, disabled, edit, use_robot, close) = (
            self.look,
            self.disabled,
            self.edit,
            self.use_robot,
            self.close,
        );
        let window_w = super::island_dock::window_width(s);
        let width = if window_w > 0.0 {
            SHEET_W.min(window_w)
        } else {
            SHEET_W
        };
        let (controls, _) = self.controls(s, k, width);
        let picker = self.sheet(s, k, controls, None);
        let question = look.asking.then(|| {
            super::panels::question(
                s,
                k,
                "bot-avatar-reroll-dialog",
                reroll(s, k, disabled, edit, use_robot),
                (340.0, false),
                move |s| edit(s).asking = false,
            )
        });
        super::panels::question(
            s,
            k,
            "bot-avatar-editor",
            super::panels::asking(picker, question),
            (SHEET_W, true),
            move |s| {
                clear_custom_flags(s);
                close(s);
            },
        )
    }

    fn controls(&self, s: &State, k: &Kit, width: f32) -> (El, f32) {
        let (look, disabled, edit, use_robot) =
            (self.look, self.disabled, self.edit, self.use_robot);
        match self.choices {
            Choices::Full(emoji) => (
                picker(s, k, look, emoji, disabled, edit, use_robot, true, width),
                dialog_height(look, width, FULL_HEIGHT),
            ),
            Choices::Appearance => (
                picker(s, k, look, "🤖", disabled, edit, use_robot, false, width),
                // Room for the error notice under the controls when there is one.
                dialog_height(
                    look,
                    width,
                    470.0 + if self.error.is_some() { 46.0 } else { 0.0 },
                ),
            ),
        }
    }

    fn sheet(self, s: &State, k: &Kit, controls: El, close: Option<fn(&mut State)>) -> El {
        // First-run setup picks an avatar; everywhere else changes one.
        let title = if matches!(self.choices, Choices::Appearance) {
            "选择 Bot 头像"
        } else {
            "更改 Bot 头像"
        };
        let body = col()
            .w_full()
            .gap(10.0)
            .pl(super::parts::SCROLL_ROOM)
            .child(controls)
            .children(self.error.map(|error| super::notice::danger(k, error)));
        super::panels::dialog_sheet(
            s,
            k,
            "bot-avatar-dialog",
            &tr(title),
            body,
            Vec::from(self.buttons),
            close,
        )
    }

    pub(crate) fn build(self, s: &State, k: &Kit, view: [f32; 2]) -> Vec<El> {
        let (look, disabled, edit, use_robot, close) = (
            self.look,
            self.disabled,
            self.edit,
            self.use_robot,
            self.close,
        );
        let standalone = super::popout::in_prompt(s);
        let width = if standalone {
            view[0]
        } else {
            SHEET_W.min(view[0] - 40.)
        };
        let (controls, height) = self.controls(s, k, width);
        // Only the layout family changes the window height. Repaints, manual resizes
        // and switching between hats keep the existing native window and its width.
        let controls = if standalone && (view[1] - height).abs() > 1. {
            let zoom = crate::theme::zoom(s);
            controls.on_mount(move |_: &mut State, tx| {
                tx.resize_window_instant((width * zoom, height * zoom));
                tx.live_only();
            })
        } else {
            controls
        };
        let sheet = self.sheet(s, k, controls, Some(close));
        let mut layers = vec![super::panels::stacked_w(
            s, k, sheet, SHEET_W, height, view, close,
        )];
        layers.extend(confirmation(s, k, look, disabled, edit, use_robot));
        layers
    }
}

/// The avatar picker: the faces seven to a row, then the angle and the two colours as
/// settings rows, the robot's only.
#[cfg(test)]
fn controls(
    s: &State,
    k: &Kit,
    look: &Look,
    emoji: &str,
    disabled: bool,
    edit: fn(&mut State) -> &mut Look,
    use_robot: fn(&mut State),
) -> El {
    let window_w = super::island_dock::window_width(s);
    let width = if window_w > 0.0 {
        SHEET_W.min(window_w)
    } else {
        SHEET_W
    };
    picker(s, k, look, emoji, disabled, edit, use_robot, true, width)
}

#[allow(clippy::too_many_arguments)]
fn picker(
    s: &State,
    k: &Kit,
    look: &Look,
    emoji: &str,
    disabled: bool,
    edit: fn(&mut State) -> &mut Look,
    use_robot: fn(&mut State),
    angle: bool,
    width: f32,
) -> El {
    let robot = emoji.is_empty() || emoji == "🤖";
    if let Some((selected, automatic)) = portraits::selection(&look.material) {
        let grid = row()
            .w_full()
            .gap(FACE_GAP)
            .flex_wrap()
            .role("radiogroup")
            .label(tr("拟人"))
            .children(portraits::CHOICES.iter().map(|&(id, name)| {
                tile(
                    k,
                    &format!("bot-avatar-portrait-{id}"),
                    name,
                    id == selected,
                    disabled,
                    move |s| {
                        edit(s).material = portrait_material(id, automatic);
                        use_robot(s);
                    },
                )
                .children(portraits::portrait(id, FACE))
            }));
        let follow = crate::theme::Toggle::new(automatic)
            .label(tr("跟随当前 AI"))
            .hide_label()
            .disabled(disabled)
            .on_toggle(move |s| {
                let look = edit(s);
                if let Some((id, automatic)) = portraits::selection(&look.material) {
                    look.material = portrait_material(id, !automatic);
                }
            })
            .build(k)
            .key("bot-avatar-portrait-follow");
        return col()
            .key("bot-avatar-portraits")
            .w_full()
            .gap(4.5)
            .child(grid)
            .child(crate::theme::hairline(k))
            .child(material_row(k, look, disabled, edit, use_robot))
            .child(crate::theme::hairline(k))
            .child(row_with(k, "跟随当前 AI", follow));
    }
    // A hidden look the account keeps is a face like any other; only a rolled one sits on the dice.
    let rolled = robot && look.rare() && !kept(s, &look.shape);
    let faces = SHAPES
        .iter()
        .chain(HIDDEN.iter().filter(|(shape, _)| kept(s, shape)));
    let rare_control = format!("picker:{}:{FACE}", look.shape);
    if look.meme() {
        let memes = row()
            .w_full()
            .gap(FACE_GAP)
            .flex_wrap()
            .role("radiogroup")
            .label(tr("表情包"))
            .children(crate::art::MEMES.iter().map(|&(meme, name, _)| {
                let mut preview = look.preview("🤖");
                preview["avatar_material"] = json!(meme);
                tile(
                    k,
                    &format!("bot-avatar-{meme}"),
                    name,
                    robot && look.material == meme,
                    disabled,
                    move |s| {
                        edit(s).material = meme.into();
                        use_robot(s);
                    },
                )
                .child(crate::art::picker_avatar(s, &preview, FACE, k.dark, false).a11y_hidden())
            }));
        return col()
            .key("bot-avatar-memes")
            .w_full()
            .gap(4.5)
            .child(memes)
            .child(crate::theme::hairline(k))
            .child(material_row(k, look, disabled, edit, use_robot));
    }
    let mut body = col().w_full().gap(4.5).child(
        row()
            .w_full()
            .gap(FACE_GAP)
            .flex_wrap()
            .role("radiogroup")
            .label(tr("默认机器人"))
            .children(faces.map(|&(shape, name)| {
                let mut preview = look.preview("🤖");
                preview["avatar_shape"] = json!(shape);
                tile(
                    k,
                    &format!("bot-avatar-{shape}"),
                    name,
                    robot && look.shape == shape,
                    disabled,
                    move |s| {
                        edit(s).shape = shape.into();
                        edit(s).asking = false;
                        use_robot(s);
                    },
                )
                .child(crate::art::picker_avatar(s, &preview, FACE, k.dark, false).a11y_hidden())
                .on_hover_change(move |s: &mut State, inside, tx| {
                    crate::art::hover_control(s, &format!("picker:{shape}:{FACE}"), inside);
                    tx.wake_after(std::time::Duration::ZERO);
                    tx.live_only();
                })
            }))
            .child(
                tile(
                    k,
                    "bot-avatar-random",
                    "随机",
                    rolled,
                    disabled,
                    move |s| {
                        let shape = edit(s).shape.clone();
                        if robot && edit(s).rare() && !kept(s, &shape) {
                            edit(s).asking = true;
                        } else {
                            roll(s, edit, use_robot);
                        }
                    },
                )
                .help(tr("随机"))
                // .bf-random: a quiet well holding the question mark.
                .fill(if rolled {
                    rune::Color::TRANSPARENT
                } else {
                    crate::theme::tint(k)
                })
                .children(look.burst.as_ref().map(|burst| burst.glow(s)))
                .child(if rolled {
                    crate::art::picker_avatar(
                        s,
                        &look.preview("🤖"),
                        FACE,
                        k.dark,
                        look.burst.is_some(),
                    )
                    .a11y_hidden()
                } else {
                    text("?")
                        .font(font(k, UNKNOWN_FACE, 600.0))
                        .color(k.c.text_muted)
                        .a11y_hidden()
                })
                .children(look.burst.as_ref().map(Burst::view))
                .on_hover_change(move |s: &mut State, inside, tx| {
                    crate::art::hover_control(s, &rare_control, inside);
                    tx.wake_after(std::time::Duration::ZERO);
                    tx.live_only();
                }),
            ),
    );
    if robot || !look.valid() {
        if angle {
            body = body
                .child(crate::theme::hairline(k))
                .child(angle_row(k, look, disabled, edit, width));
        }
        body = body
            .child(crate::theme::hairline(k))
            .child(material_row(k, look, disabled, edit, use_robot));
        body = body
            .child(crate::theme::hairline(k))
            .child(tint(
                s,
                k,
                "body",
                "本体颜色",
                &look.body,
                disabled,
                move |s| &mut edit(s).body,
            ))
            .child(crate::theme::hairline(k))
            .child(tint(
                s,
                k,
                "face",
                "脸部颜色",
                &look.face,
                disabled,
                move |s| &mut edit(s).face,
            ));
    }
    body.key("bot-avatar-robots")
}

/// A face's cell: seven fill the 376pt row 6pt apart (.bf-picker).
const FACE: f32 = 48.5;
/// The "?" on the random key before a face is rolled: a drawing, not a line of text.
const UNKNOWN_FACE: f32 = 26.0;
const FACE_GAP: f32 = 12.0;
/// The controls' column: the 11 swatches and the wheel, 20pt circles 6pt apart, padded 4pt.
const CONTROL_W: f32 = 12.0 * 20.0 + 11.0 * 6.0 + 8.0;
const SHEET_GUTTERS: f32 = 24.0 + 2.0 * super::parts::SCROLL_ROOM;
/// The avatar dialogs' width: seven faces to a row and the colour rows whole, between the body's
/// 12pt sides and the scrollbar's room (and half a point spare, so float sums never wrap a face).
pub(crate) const SHEET_W: f32 = 7.0 * FACE + 6.0 * FACE_GAP + SHEET_GUTTERS + 0.5;

pub(super) const MEME_HEIGHT: f32 = 220.0;
pub(super) const FULL_HEIGHT: f32 = 550.0;

pub(super) fn dialog_height(look: &Look, width: f32, full_height: f32) -> f32 {
    if look.meme() {
        return MEME_HEIGHT;
    }
    if portraits::selection(&look.material).is_none() {
        return full_height;
    }
    let grid_width = width - SHEET_GUTTERS;
    let columns = (((grid_width + FACE_GAP) / (FACE + FACE_GAP)) as usize).max(1);
    let extra_rows = portraits::CHOICES.len().div_ceil(columns) - 1;
    // Start with the one-row meme dialog and add wrapped faces and the follow switch row.
    MEME_HEIGHT + extra_rows as f32 * (FACE + FACE_GAP) + 10.0 + 32.0
}

/// The picker's settings rows: the title on the left, the control flush right.
/// The Angle row: a slider from -45° to 45° in 5° steps.
fn angle_row(
    k: &Kit,
    look: &Look,
    disabled: bool,
    edit: fn(&mut State) -> &mut Look,
    width: f32,
) -> El {
    let angle = look.angle;
    let label_w = rune::text::measure(&tr("角度"), &[], font(k, 13.0, 500.0), None)
        .0
        .ceil();
    let slider_w = (width - SHEET_GUTTERS - label_w - 8.0).clamp(120.0, CONTROL_W);
    let slider = super::slider(
        k,
        "bot-avatar-angle",
        &tr("角度"),
        angle as f32,
        -45.0..=45.0,
        5.0,
        slider_w,
        &format!("{angle}°"),
        move |s: &mut State, value| edit(s).angle = value.round() as i64,
    )
    .min_w(0.0)
    .grow(1.0)
    .max_w(CONTROL_W);
    let slider = if disabled {
        slider.disabled(true).opacity(0.45)
    } else {
        slider
    };
    row_with(k, "角度", slider)
}

fn portrait_material(id: &str, automatic: bool) -> String {
    if automatic {
        format!("portrait-auto-{id}")
    } else {
        format!("portrait-{id}")
    }
}

/// Choose the avatar style and show its own set of choices.
fn material_row(
    k: &Kit,
    look: &Look,
    disabled: bool,
    edit: fn(&mut State) -> &mut Look,
    use_robot: fn(&mut State),
) -> El {
    let mut group = super::choice_group::ChoiceGroup::new("bot-avatar-material", tr("风格"))
        .fit_row()
        .disabled(disabled);
    for &(material, name) in MATERIALS {
        group = group.choice(super::choice_group::Choice::new(
            format!(
                "bot-avatar-material-{}",
                if material.is_empty() {
                    "plain"
                } else {
                    material
                }
            ),
            tr(name),
            look.material == material,
            move |s| edit(s).material = material.into(),
        ));
    }
    group = group.choice(super::choice_group::Choice::new(
        "bot-avatar-material-meme",
        tr("表情包"),
        look.meme(),
        move |s| {
            if !edit(s).meme() {
                edit(s).material = crate::art::MEMES[0].0.into();
                use_robot(s);
            }
        },
    ));
    group = group.choice(super::choice_group::Choice::new(
        "bot-avatar-material-portrait",
        tr("拟人"),
        portraits::selection(&look.material).is_some(),
        move |s| {
            if portraits::selection(&edit(s).material).is_none() {
                edit(s).material = portrait_material(portraits::CHOICES[0].0, false);
                use_robot(s);
            }
        },
    ));
    row_with(k, "风格", group.build(k))
}

fn row_with(k: &Kit, title: &str, control: El) -> El {
    row()
        .w_full()
        .min_h(32.0)
        .center_y()
        .justify_between()
        .gap(8.0)
        .child(label(k, title))
        .child(control)
}

fn label(k: &Kit, key: &str) -> El {
    text(tr(key))
        .font(font(k, 13.0, 500.0))
        .color(k.c.text_base)
}

fn valid_tint(value: &str) -> bool {
    let value = value.trim();
    value.is_empty() || parse(value).is_some()
}

fn tile(
    k: &Kit,
    key: &str,
    name: &str,
    selected: bool,
    disabled: bool,
    select: impl Fn(&mut State) + 'static,
) -> El {
    let mut button = el()
        .key(key)
        .role("radio")
        .label(tr(name))
        .checked(selected)
        .size(FACE, FACE)
        .center()
        .radius(crate::theme::radius::MD)
        .focusable(!disabled)
        .disabled(disabled)
        .focus_halo(k, crate::theme::radius::MD);
    if selected {
        // aria-pressed: a 2pt accent outline 1pt out.
        button = button.outline(2.0, 1.0, crate::theme::accent_line(k, k.c.bg_accent));
    }
    if disabled {
        button = button.opacity(0.45);
    } else {
        button = button.on_press(select).press_on_return();
    }
    button
}

/// A colour row: no colour, the palette and the wheel, 20pt circles 6pt apart (.glass-swatch).
/// The wheel opens the hex field, which also stays out while the colour is off the palette.
fn tint(
    s: &State,
    k: &Kit,
    field: &str,
    name: &str,
    current: &TextEdit,
    disabled: bool,
    edit: impl Fn(&mut State) -> &mut TextEdit + Copy + 'static,
) -> El {
    let value = current.text.trim();
    let custom_key = format!("bot-avatar-{field}-custom");
    let custom = s.edits.contains_key(&custom_key)
        || current.focused
        || !SWATCHES
            .iter()
            .any(|(color, _)| color.eq_ignore_ascii_case(value));
    // Drags sideways when the row is wider than its column (a phone); the padding keeps the
    // selected outline inside the scroll clip.
    let mut swatches = row()
        .gap(6.0)
        .px(4.0)
        .py(4.0)
        .shrink()
        .min_w(0.0)
        .scroll_x()
        .role("radiogroup")
        .label(tr(name));
    for (index, &(color, title)) in SWATCHES.iter().enumerate() {
        let selected = !custom && value.eq_ignore_ascii_case(color);
        let clear_custom = custom_key.clone();
        let mut swatch = el()
            .key(format!("bot-avatar-{field}-swatch-{index}"))
            .role("radio")
            .label(tr(title))
            .checked(selected)
            .focusable(!disabled)
            .disabled(disabled)
            .size(20.0, 20.0)
            .radius(crate::theme::radius::PILL)
            .border(0.5, crate::theme::control_line(k, k.c.text_base.alpha(0.2)))
            .focus_halo(k, crate::theme::radius::PILL)
            .on_press(move |s: &mut State| {
                let target = edit(s);
                target.replace_text(color);
                target.focused = false;
                s.edits.remove(&clear_custom);
            });
        swatch = match parse(color) {
            Some(fill) => swatch.fill(fill),
            None => {
                let half = 1.0 / (20.0 * std::f32::consts::SQRT_2);
                let ink = k.c.text_muted;
                let clear = ink.alpha(0.0);
                swatch.linear_gradient(
                    135_f32.to_radians(),
                    [
                        (0.0, clear),
                        (0.5 - half, clear),
                        (0.5 - half, ink),
                        (0.5 + half, ink),
                        (0.5 + half, clear),
                        (1.0, clear),
                    ],
                )
            }
        };
        if selected {
            swatch = swatch.outline(1.5, 2.0, k.c.text_base);
        }
        swatches = swatches.child(swatch);
    }
    let flag = custom_key.clone();
    let mut wheel = el()
        .key(format!("bot-avatar-{field}-wheel"))
        .role("button")
        .label(genmubot_client_core::i18n::t("{0}：自定义", &[&tr(name)]))
        .expanded(custom)
        .focusable(!disabled)
        .disabled(disabled)
        .size(20.0, 20.0)
        .radius(crate::theme::radius::PILL)
        .border(0.5, crate::theme::control_line(k, k.c.text_base.alpha(0.2)))
        .focus_halo(k, crate::theme::radius::PILL)
        .linear_gradient(
            135_f32.to_radians(),
            [
                (0.0, parse("#ef4765").unwrap()),
                (0.25, parse("#f2b705").unwrap()),
                (0.5, parse("#36b37e").unwrap()),
                (0.75, parse("#2f7bf6").unwrap()),
                (1.0, parse("#e255b5").unwrap()),
            ],
        )
        .on_press(move |s: &mut State| {
            s.toggle_edit_flag(&flag);
        });
    if custom && !value.is_empty() {
        wheel = wheel.outline(1.5, 2.0, k.c.text_base);
    }
    let mut block = col()
        .w_full()
        .gap(6.0)
        .child(row_with(k, name, swatches.child(wheel)));
    if custom {
        let input_label = genmubot_client_core::i18n::t("{0}：自定义", &[&tr(name)]);
        let invalid = !valid_tint(&current.text);
        block = block.child(
            crate::theme::well_state(
                k,
                TextInput::new(current)
                    .label(format!("{input_label} (#RRGGBB)"))
                    .placeholder("#RRGGBB")
                    .width(None)
                    .height(32.0)
                    .invalid(invalid)
                    .disabled(disabled)
                    .on_edit(edit)
                    .plain()
                    .build(k),
                crate::theme::Field::new(current.focused)
                    .invalid(invalid)
                    .disabled(disabled),
            )
            .key(format!("bot-avatar-{field}-color")),
        );
        if invalid {
            block = block.child(
                super::field::field_error(k, "未知的头像颜色")
                    .key(format!("bot-avatar-{field}-error")),
            );
        }
    }
    block
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Key, KeyEvent, Mods, Runtime};

    #[test]
    fn a_new_bot_starts_on_a_random_everyday_hat_and_colour() {
        let looks: Vec<Look> = (0..64).map(|_| Look::default()).collect();
        for look in &looks {
            assert!(SHAPES.iter().any(|(shape, _)| *shape == look.shape));
            assert!(SWATCHES.iter().any(|(tint, _)| *tint == look.body.text));
            assert_eq!((look.angle, look.face.text.as_str()), (-20, ""));
        }
        assert!(looks.iter().any(|look| look.shape != looks[0].shape));
    }

    #[test]
    fn random_shape_odds_and_palette_include_defaults_without_changing_the_angle() {
        for (chance, expected) in [
            (0.0, "shape_16"),
            (0.009999, "shape_16"),
            (0.01, "shape_15"),
            (0.059999, "shape_15"),
        ] {
            let mut look = Look {
                angle: 35,
                ..Default::default()
            };
            look.apply_roll([chance, 0.0, 0.0, 0.999999]);
            assert_eq!(look.shape, expected);
            assert_eq!(look.angle, 35);
            assert!(look.body.text.is_empty());
            assert_eq!(look.face.text, SWATCHES.last().unwrap().0);
        }
        assert_eq!(SHAPES.len(), 27);
        for (index, &(shape, _)) in SHAPES.iter().enumerate() {
            assert!(!matches!(shape, "shape_13" | "shape_15" | "shape_16"));
            let mut look = Look::default();
            look.apply_roll([0.06, (index as f64 + 0.5) / 27.0, 0.0, 0.0]);
            assert_eq!(look.shape, shape);
        }
    }

    #[test]
    fn a_rare_roll_in_first_run_setup_plays_and_ends() {
        let mut s = State {
            fixture: true,
            onboarding: crate::onboarding::Onboarding::fixture("bot"),
            ..State::default()
        };
        s.onboarding.look.apply_roll([0.0; 4]);
        assert!(poll(&mut s, 0.0, &mut rune::Tx::default()));
        assert!(s.onboarding.look.burst.is_some());
        assert!(poll(&mut s, 3.0, &mut rune::Tx::default()));
        assert!(s.onboarding.look.burst.is_none());
    }

    fn picker(s: &State, _: &mut rune::Cx<State>) -> El {
        let k = crate::theme::kit(false);
        el().w_full()
            .h_full()
            .child(controls(
                s,
                &k,
                &s.new_bot_look,
                "🤖",
                s.busy,
                |s| &mut s.new_bot_look,
                |s| {
                    s.edits.insert("picked-robot".into(), TextEdit::new("🤖"));
                },
            ))
            .children(confirmation(
                s,
                &k,
                &s.new_bot_look,
                s.busy,
                |s| &mut s.new_bot_look,
                |s| {
                    s.edits.insert("picked-robot".into(), TextEdit::new("🤖"));
                },
            ))
    }

    fn click(rt: &mut Runtime<State>, key: &str) {
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    }

    #[test]
    fn portrait_style_saves_the_manual_choice_and_follow_mode_without_losing_robot_looks() {
        let mut state = State {
            new_bot_look: Look::from_bot(&json!({"avatar_shape": "shape_09"})),
            ..State::default()
        };
        state.new_bot_look.begin_edit();
        let mut rt = Runtime::new(state, picker, (640.0, 900.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let robot_tile = rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("bot-avatar-shape_09"))
            .unwrap();
        click(&mut rt, "bot-avatar-material-portrait");
        let elements = rt.elements();
        for &(id, _) in portraits::CHOICES {
            let key = format!("bot-avatar-portrait-{id}");
            let tile = elements
                .iter()
                .find(|element| element.key.as_deref() == Some(&key))
                .unwrap();
            assert_eq!(tile.target[2..], robot_tile.target[2..]);
            let children = format!("{}/", tile.path);
            assert!(
                elements
                    .iter()
                    .all(|element| element.text.is_none() || !element.path.starts_with(&children))
            );
        }
        click(&mut rt, "bot-avatar-portrait-claude");
        click(&mut rt, "bot-avatar-portrait-follow");
        let saved = rt.state.new_bot_look.preview("🤖");
        assert_eq!(saved["avatar_material"], "portrait-auto-claude");
        assert_eq!(saved["avatar_shape"], "shape_09");
        assert!(Look::from_bot(&saved).changes(&saved).is_empty());

        click(&mut rt, "bot-avatar-portrait-follow");
        assert_eq!(
            rt.state.new_bot_look.changes(&saved)["avatar_material"],
            "portrait-claude"
        );
        click(&mut rt, "bot-avatar-material-meme");
        assert!(rt.find("bot-avatar-milk-frog").is_some());
        click(&mut rt, "bot-avatar-material-plain");
        assert!(rt.find("bot-avatar-shape_09").is_some());
        assert_eq!(
            rt.state.new_bot_look.preview("🤖")["avatar_shape"],
            "shape_09"
        );
        rt.state.new_bot_look.cancel_edit();
        assert_eq!(rt.state.new_bot_look.preview("🤖")["avatar_material"], "");
    }

    #[test]
    fn the_material_is_picked_saved_and_drawn_with_the_face() {
        let saved = json!({"avatar_shape":"shape_05","avatar_material":"glass"});
        let mut rt = Runtime::new(
            State {
                new_bot_look: Look::from_bot(&saved),
                ..State::default()
            },
            picker,
            (640.0, 900.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.state.new_bot_look.changes(&saved).is_empty());
        click(&mut rt, "bot-avatar-material-felt");
        assert_eq!(
            rt.state.new_bot_look.preview("🤖")["avatar_material"],
            "felt"
        );
        assert_eq!(
            rt.state.new_bot_look.changes(&saved)["avatar_material"],
            "felt"
        );
        click(&mut rt, "bot-avatar-material-plain");
        assert_eq!(rt.state.new_bot_look.changes(&saved)["avatar_material"], "");
        // Anything else read back is drawn plain.
        assert_eq!(
            Look::from_bot(&json!({"avatar_material":"wood"})).material,
            ""
        );
    }

    #[test]
    fn rare_reroll_requires_confirmation_and_disabled_random_does_nothing() {
        let mut state = State {
            new_bot_look: Look::from_bot(&json!({"avatar_shape":"shape_16","avatar_angle":25})),
            ..State::default()
        };
        state.new_bot_look.apply_roll([0.0; 4]);
        state.new_bot_look.burst.as_mut().unwrap().sample(0.0);
        state.new_bot_look.burst.as_mut().unwrap().sample(0.4);
        let mut rt = Runtime::new(state, picker, (640.0, 900.0), Env::new(false, 1.0));
        rt.frame(0.0);
        click(&mut rt, "bot-avatar-random");
        assert!(rt.find("bot-avatar-reroll-dialog").is_some());
        assert_eq!(rt.state.new_bot_look.shape, "shape_16");
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(!rt.state.new_bot_look.asking);
        assert_eq!(rt.state.new_bot_look.shape, "shape_16");
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.find("bot-avatar-reroll-dialog").is_some());
        click(&mut rt, "bot-avatar-reroll-confirm");
        assert!(!rt.state.new_bot_look.asking);
        assert_eq!(rt.state.new_bot_look.angle, 25);
        assert_eq!(rt.state.edits["picked-robot"].text, "🤖");
        rt.update(|s, _| {
            s.busy = true;
        });
        rt.frame(0.0);
        let before = rt.state.new_bot_look.preview("🤖");
        click(&mut rt, "bot-avatar-random");
        assert!(!rt.state.new_bot_look.asking);
        assert_eq!(rt.state.new_bot_look.preview("🤖"), before);
    }

    #[test]
    fn a_hidden_look_the_account_keeps_is_picked_like_any_other() {
        let state = State {
            boot: json!({"entitlements":{"items":["avatar:shape_16","theme:wisteria"]}}),
            ..State::default()
        };
        let mut rt = Runtime::new(state, picker, (640.0, 900.0), Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(rt.find("bot-avatar-shape_15").is_none());
        rt.update(|_, tx| tx.focus("bot-avatar-shape_16", true));
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(rt.state.new_bot_look.shape, "shape_16");
        assert_eq!(rt.state.edits["picked-robot"].text, "🤖");
        // It can be had again whenever, so the dice rolls on without asking.
        click(&mut rt, "bot-avatar-random");
        assert!(!rt.state.new_bot_look.asking);
        assert!(rt.find("bot-avatar-reroll-dialog").is_none());
        // Without it, the same look is the dice's own and no face to pick.
        rt.update(|s, _| {
            s.boot = Value::Null;
            s.new_bot_look = Look::from_bot(&json!({"avatar_shape":"shape_16"}));
        });
        rt.frame(0.0);
        assert!(rt.find("bot-avatar-shape_16").is_none());
        click(&mut rt, "bot-avatar-random");
        assert!(rt.state.new_bot_look.asking);
    }

    #[test]
    fn burst_flight_ends_and_reduce_motion_keeps_the_roll_without_particles() {
        for legendary in [false, true] {
            let mut burst = Burst::new(legendary);
            assert_eq!(burst.particles.len(), if legendary { 18 } else { 10 });
            assert!(burst.sample(0.0));
            assert_eq!(burst.particles[0].opacity.get(), 0.0);
            assert!(burst.sample(0.4));
            assert!(burst.particles[0].opacity.get() > 0.0);
            assert!(burst.particles[0].offset.get()[1] < -10.0);
            let end = if legendary { 2.2 } else { 1.4 };
            assert!(burst.sample(end - 0.05));
            let rotation = if legendary { 600_f32 } else { 90_f32 }.to_radians();
            assert!((burst.particles[0].rotation - rotation).abs() < 0.001);
            assert_eq!(burst.particles[0].opacity.get(), 0.0);
            if legendary {
                assert!((burst.glow_rotation - 420_f32.to_radians()).abs() < 0.01);
            }
            assert!(!burst.sample(end));
        }
        let mut state = State {
            fixture: true,
            panel: Some("new-bot".into()),
            ..State::default()
        };
        state.new_bot_look.apply_roll([0.0; 4]);
        state.motion.observe(640.0, false, true);
        assert!(poll(&mut state, 0.0, &mut rune::Tx::default()));
        assert_eq!(state.new_bot_look.shape, "shape_16");
        assert!(state.new_bot_look.burst.is_none());
    }

    mod localization_tests {
        use super::*;

        #[test]
        #[ignore = "switches the whole process's language; run alone: cargo test --lib localization_tests -- --ignored --test-threads=1"]
        fn avatar_dialog_fits_within_bounds_across_all_15_languages() {
            let langs = [
                "zh", "zh-Hant", "en", "ja", "ko", "de", "es", "fr", "id", "it", "nl", "pl", "pt",
                "ru", "tr",
            ];
            let material_keys = [
                "bot-avatar-material-plain",
                "bot-avatar-material-glass",
                "bot-avatar-material-felt",
                "bot-avatar-material-meme",
                "bot-avatar-material-portrait",
            ];
            for lang in langs {
                genmubot_client_core::i18n::set_language(lang);
                let mut rt = Runtime::new(
                    State {
                        fixture: true,
                        ..State::default()
                    },
                    |s, _| {
                        let k = crate::theme::kit(false);
                        let buttons = [
                            crate::theme::Button::new(tr("返回"))
                                .variant(rune_kit::ButtonVariant::Neutral)
                                .build(&k),
                            crate::theme::Button::new(tr("继续"))
                                .variant(rune_kit::ButtonVariant::Submit)
                                .build(&k),
                        ];
                        el().w_full().h_full().children(
                            Dialog {
                                look: &s.new_bot_look,
                                choices: Choices::Appearance,
                                disabled: false,
                                edit: |s| &mut s.new_bot_look,
                                use_robot: |_| {},
                                close: |_| {},
                                buttons,
                                error: None,
                            }
                            .build(s, &k, [1180.0, 820.0]),
                        )
                    },
                    (1180.0, 820.0),
                    Env::new(false, 1.0),
                );
                rt.frame(0.0);
                let elems = rt.elements();
                let rect_of = |key: &str| {
                    elems
                        .iter()
                        .find(|e| e.key.as_deref() == Some(key))
                        .unwrap_or_else(|| panic!("{lang}: missing {key}"))
                        .rect
                };
                let dialog = rect_of("bot-avatar-dialog");
                let track = rect_of("bot-avatar-material");
                assert!(
                    track[0] >= dialog[0] + 8.0
                        && track[0] + track[2] <= dialog[0] + dialog[2] - 8.0,
                    "{lang}: material track {track:?} overflows dialog {dialog:?}"
                );
                let mut prev_right = track[0];
                for key in material_keys {
                    let r = rect_of(key);
                    assert!(
                        r[0] >= prev_right - 0.5 && r[0] + r[2] <= track[0] + track[2] + 0.5,
                        "{lang}: {key} {r:?} overflows or overlaps inside track {track:?} (prev_right={prev_right})"
                    );
                    prev_right = r[0] + r[2];
                }
                for field in ["body", "face"] {
                    let wheel = rect_of(&format!("bot-avatar-{field}-wheel"));
                    assert!(
                        wheel[0] + wheel[2] <= dialog[0] + dialog[2] - 8.0,
                        "{lang}: {field} wheel {wheel:?} overflows dialog {dialog:?}"
                    );
                }
            }
            genmubot_client_core::i18n::set_language("zh");
        }
    }

    #[test]
    fn meme_and_portrait_stay_valid_omit_invalid_hidden_tints_and_show_hex_error() {
        let saved = json!({"avatar_shape": "shape_05", "avatar_material": ""});
        let mut state = State {
            new_bot_look: Look::from_bot(&saved),
            ..State::default()
        };
        state.new_bot_look.body.replace_text("not-a-hex");
        let mut rt = Runtime::new(state, picker, (640.0, 900.0), Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(!rt.state.new_bot_look.valid());
        assert!(rt.find("bot-avatar-body-error").is_some());

        click(&mut rt, "bot-avatar-material-meme");
        assert!(rt.state.new_bot_look.valid());
        let meme_changes = rt.state.new_bot_look.changes(&saved);
        assert!(meme_changes.contains_key("avatar_material"));
        assert!(!meme_changes.contains_key("avatar_body"));
        assert!(!meme_changes.contains_key("avatar_face"));

        click(&mut rt, "bot-avatar-material-portrait");
        assert!(rt.state.new_bot_look.valid());
        let portrait_changes = rt.state.new_bot_look.changes(&saved);
        assert!(portrait_changes.contains_key("avatar_material"));
        assert!(!portrait_changes.contains_key("avatar_body"));
        assert!(!portrait_changes.contains_key("avatar_face"));
    }

    #[test]
    fn custom_color_flag_clears_on_swatch_press_and_close_without_dual_selection() {
        let mut state = State {
            new_bot_look: Look::from_bot(&json!({"avatar_body": "#6f50f2"})),
            ..State::default()
        };
        state.new_bot_look.begin_edit();
        let mut rt = Runtime::new(state, picker, (640.0, 900.0), Env::new(false, 1.0));
        rt.frame(0.0);

        click(&mut rt, "bot-avatar-body-wheel");
        assert!(rt.state.edits.contains_key("bot-avatar-body-custom"));
        assert!(rt.find("bot-avatar-body-color").is_some());
        let wheel = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("bot-avatar-body-wheel"))
            .unwrap();
        assert_eq!(wheel.expanded, Some(true));

        click(&mut rt, "bot-avatar-body-swatch-2");
        assert!(!rt.state.edits.contains_key("bot-avatar-body-custom"));
        assert!(rt.find("bot-avatar-body-color").is_none());
        let wheel = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("bot-avatar-body-wheel"))
            .unwrap();
        assert_eq!(wheel.expanded, Some(false));
        assert_eq!(rt.state.new_bot_look.body.text, "#2f7bf6");

        click(&mut rt, "bot-avatar-body-wheel");
        assert!(rt.state.edits.contains_key("bot-avatar-body-custom"));
        rt.update(|s, _| clear_custom_flags(s));
        assert!(!rt.state.edits.contains_key("bot-avatar-body-custom"));
    }

    #[test]
    fn angle_slider_fits_360pt_phone_without_overflow() {
        let state = State {
            fixture: true,
            new_bot_look: Look::from_bot(&json!({"avatar_shape": "shape_05"})),
            ..State::default()
        };
        state.popouts.width.set(Some(360.0));
        let mut rt = Runtime::new(
            state,
            |s, _| {
                let k = crate::theme::kit(false);
                let buttons = [
                    crate::theme::Button::new(tr("取消"))
                        .variant(rune_kit::ButtonVariant::Ghost)
                        .build(&k),
                    crate::theme::Button::new(tr("保存"))
                        .variant(rune_kit::ButtonVariant::Submit)
                        .build(&k),
                ];
                let (dialog, _) = Dialog {
                    look: &s.new_bot_look,
                    choices: Choices::Full("🤖"),
                    disabled: false,
                    edit: |s| &mut s.new_bot_look,
                    use_robot: |_| {},
                    close: |_| {},
                    buttons,
                    error: None,
                }
                .in_place(s, &k);
                el().w_full().h_full().child(dialog)
            },
            (360.0, 760.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let angle = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("bot-avatar-angle"))
            .expect("angle slider must render");
        assert!(
            angle.rect[0] + angle.rect[2] <= 360.0,
            "angle slider {:?} must fit inside 360pt phone viewport",
            angle.rect
        );
    }
}
