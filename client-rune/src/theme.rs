//! Colours shared by the workbench and first-run setup.
use rune::{Color, El, TextStyle, el};
use rune_kit::Kit;

/// The one corner scale, from the Genmubot UI design system (shapes): five steps and the pill.
/// Every component takes its corners from here; a test keeps literal radii out of the views.
pub mod radius {
    /// Small marks: badges, progress tracks, chart bars, inline code.
    pub const XS: f32 = 4.0;
    /// Small pieces inside a control: slider keys, thumbnails, previews.
    pub const SM: f32 = 6.0;
    /// Controls, fields, rows, cards, avatars, icon keys, menu items.
    pub const MD: f32 = 8.0;
    /// Panels, popovers, menus, glass surfaces.
    pub const LG: f32 = 12.0;
    /// Sheets: the composer, onboarding, clay surfaces.
    pub const XL: f32 = 16.0;
    /// Fully round: circles, pills, switches and dots. The renderer stops at half the short side.
    pub const PILL: f32 = 999.0;
}

pub fn parse(value: &str) -> Option<Color> {
    let bytes = value.strip_prefix('#')?;
    if bytes.len() != 6 || !bytes.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let channel = |at| {
        u8::from_str_radix(&bytes[at..at + 2], 16).ok().map(|v| {
            let srgb = v as f32 / 255.0;
            if srgb <= 0.04045 {
                srgb / 12.92
            } else {
                ((srgb + 0.055) / 1.055).powf(2.4)
            }
        })
    };
    Some(Color {
        r: channel(0)?,
        g: channel(2)?,
        b: channel(4)?,
        a: 1.0,
    })
}
fn c(value: &str) -> Color {
    parse(value).expect("static palette colour")
}

/// The house palette (UI spec, Colour). Each role picks a step from a colour ramp.
pub mod palette {
    /// Canvas: the page, light.
    pub const PAPER_50: &str = "#F3F1EC";
    pub const PAPER_900: &str = "#252420";
    /// Surface: the opaque face and the key face, light.
    pub const STONE_50: &str = "#FAF6ED";
    pub const STONE_100: &str = "#EFEBE2";
    pub const STONE_200: &str = "#DAD6CD";
    /// Muted: neutral fills (a chart's "other", a plain series).
    pub const SLATE_600: &str = "#6B6F76";
    /// Ink: text, light; the page, dark.
    pub const GRAPHITE_900: &str = "#1F1E1C";
    pub const GRAPHITE_800: &str = "#3B3A38";
    pub const GRAPHITE_700: &str = "#535250";
    pub const GRAPHITE_600: &str = "#6D6C68";
    pub const GRAPHITE_400: &str = "#A2A19F";
    pub const GRAPHITE_300: &str = "#BEBDBB";
    /// Indigo preset and chart colours.
    pub const INDIGO_400: &str = "#7E9AFE";
    #[cfg(test)]
    pub const INDIGO_600: &str = "#3A4FD1";
    /// Info, accent, warning, success, danger.
    pub const SKY_500: &str = "#4C93C9";
    pub const CORAL_300: &str = "#FEA28B";
    pub const CORAL_500: &str = "#E2664B";
    pub const AMBER_400: &str = "#E0A23A";
    pub const SAGE_500: &str = "#6E8A6A";
    pub const SAGE_900: &str = "#1A2817";
    pub const CRIMSON_600: &str = "#C23B3B";
}
use palette::*;

/// One theme: a paper and an accent. Every other colour of the interface follows from the two
/// (`Tones`), so choosing a theme changes paper, words, icons, keys and lights together.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct ColourTheme {
    pub id: &'static str,
    pub name: &'static str,
    /// Hue in degrees, then the chroma of the light and of the dark paper (OKLCH).
    paper: [f32; 3],
    /// Hue and chroma of the accent.
    accent: [f32; 2],
    /// Hues of the light in the page's two corners in Flow. Glass needs light to show through it,
    /// so every theme has some; without a hue it is silver.
    lights: [f32; 2],
}

const fn colour_theme(
    id: &'static str,
    name: &'static str,
    paper: [f32; 3],
    accent: [f32; 2],
    lights: [f32; 2],
) -> ColourTheme {
    ColourTheme {
        id,
        name,
        paper,
        accent,
        lights,
    }
}

/// The first is the default. Wisteria shows once a redeem code has given it (`theme:wisteria`).
#[rustfmt::skip]
pub(crate) const THEMES: [ColourTheme; 11] = [
    colour_theme("teal", "松石青", [90.0, 0.007, 0.003], [187.0, 0.085], [187.0, 225.0]),
    colour_theme("ocean", "海蓝", [245.0, 0.013, 0.032], [250.0, 0.125], [245.0, 200.0]),
    colour_theme("indigo", "靛蓝", [275.0, 0.013, 0.040], [272.0, 0.165], [272.0, 235.0]),
    colour_theme("wisteria", "藤紫", [300.0, 0.015, 0.028], [300.0, 0.115], [300.0, 265.0]),
    colour_theme("mulberry", "桑葚紫", [345.0, 0.013, 0.025], [340.0, 0.105], [340.0, 300.0]),
    colour_theme("sakura", "樱粉", [5.0, 0.018, 0.022], [5.0, 0.130], [5.0, 345.0]),
    colour_theme("coral", "珊瑚", [50.0, 0.018, 0.017], [35.0, 0.140], [35.0, 70.0]),
    colour_theme("amber", "琥珀", [82.0, 0.026, 0.019], [70.0, 0.110], [75.0, 50.0]),
    colour_theme("olive", "橄榄绿", [108.0, 0.022, 0.018], [112.0, 0.085], [112.0, 85.0]),
    colour_theme("pine", "墨绿", [150.0, 0.014, 0.024], [155.0, 0.085], [155.0, 185.0]),
    colour_theme("graphite", "石墨", [90.0, 0.0, 0.0], [90.0, 0.0], [90.0, 90.0]),
];

/// The hues a theme's name stands for, or those of a colour of the owner's own (`#rrggbb`).
pub(crate) fn colour_theme_of(id: &str) -> ColourTheme {
    if let Some(theme) = THEMES.iter().find(|theme| theme.id == id) {
        return *theme;
    }
    let Some(colour) = parse(id) else {
        return THEMES[0];
    };
    let [_, a, b, _] = colour.to_oklab();
    let chroma = a.hypot(b);
    let hue = if chroma < 0.01 {
        90.0
    } else {
        b.atan2(a).to_degrees()
    };
    colour_theme(
        "custom",
        "自定义",
        [hue, (chroma * 0.11).min(0.018), (chroma * 0.24).min(0.034)],
        [hue, chroma.min(0.165)],
        [hue; 2],
    )
}

pub(crate) fn chosen_theme(s: &crate::model::State) -> ColourTheme {
    colour_theme_of(&s.colour_theme)
}

fn tone([lightness, chroma, hue]: [f32; 3]) -> Color {
    let (sin, cos) = hue.to_radians().sin_cos();
    let mapped = Color::from_oklab_mapped([lightness, chroma * cos, chroma * sin, 1.0]);
    // Whole sRGB steps, as a hand-written colour has, so a contrast ratio is the drawn one.
    let [r, g, b, _] = mapped.premul_srgb(1.0);
    let step = |v: f32| rune::color::srgb_decode((v * 255.0).round() / 255.0);
    Color {
        r: step(r),
        g: step(g),
        b: step(b),
        a: 1.0,
    }
}

/// A theme's colours in light or dark. Lightness is the same for every theme, so all of them
/// read as well as the default; only hue and chroma differ.
#[derive(Clone, Copy)]
pub(crate) struct Tones {
    pub page: Color,
    /// What panels stand on, and the lighter (in dark, raised) face of a card or key.
    pub sheet: Color,
    pub face: Color,
    /// A step into the paper, for code and table heads.
    layer_02: Color,
    pub(crate) layer_03: Color,
    pub ink: Color,
    pub(crate) weak: Color,
    muted: Color,
    /// Every resting glyph.
    pub icon: Color,
    /// A switch, slider or chosen row; the words in the accent; the primary key.
    pub control: Color,
    pub(crate) label: Color,
    pub action: Color,
    /// Clay's soft keys, light to deep.
    clay: [Color; 3],
}

impl ColourTheme {
    /// The light in the page's two corners.
    pub(crate) fn light_tones(&self) -> [Color; 2] {
        let chroma = match self.accent[1] {
            grey if grey < 0.02 => 0.0,
            chroma => chroma.max(0.09),
        };
        self.lights.map(|hue| tone([0.66, chroma, hue]))
    }

    /// What dark glass multiplies the page behind it by: the night paper's own hue, so warm
    /// light stays warm instead of turning to mud.
    pub(crate) fn glass_dim(&self) -> Color {
        let [hue, _, night] = self.paper;
        tone([0.46, night * 2.0, hue])
    }

    pub(crate) fn tones(&self, dark: bool) -> Tones {
        let [hue, light, night] = self.paper;
        let [accent, chroma] = self.accent;
        let paper = |l, c| tone([l, c, hue]);
        let tinted = |l, share: f32| tone([l, chroma * share, accent]);
        // Black on white rather than grey on grey where the theme has no hue of its own.
        let grey = chroma == 0.0;
        if dark {
            Tones {
                page: paper(0.235, night),
                sheet: paper(0.300, night * 1.25),
                face: paper(0.345, night * 1.1),
                layer_02: paper(0.285, night * 1.15),
                layer_03: paper(0.345, night * 1.1),
                ink: paper(0.957, night.min(0.012)),
                weak: paper(0.80, (night * 0.8).min(0.02)),
                muted: paper(0.71, (night * 0.9).min(0.024)),
                icon: tone([0.76, (chroma * 0.6).min(0.07), accent]),
                control: tinted(0.66, 0.85),
                label: tinted(0.91, 0.4),
                action: tinted(if grey { 0.90 } else { 0.78 }, 0.7),
                clay: [(0.38, 0.22), (0.42, 0.26), (0.48, 0.32)].map(|(l, c)| tinted(l, c)),
            }
        } else {
            Tones {
                page: paper(0.957, light),
                sheet: paper(0.945, light * 1.7),
                face: paper(0.987, light * 0.6),
                layer_02: paper(0.935, light * 1.2),
                layer_03: paper(0.88, light * 1.4),
                ink: paper(0.235, (light * 1.2).min(0.028)),
                weak: paper(0.44, light.min(0.02)),
                muted: paper(0.53, light.min(0.02)),
                icon: tone([0.50, (chroma * 0.6).min(0.07), accent]),
                control: tinted(0.51, 1.0),
                label: tinted(0.38, 0.8),
                action: tinted(if grey { 0.28 } else { 0.44 }, 0.95),
                clay: [(0.965, 0.12), (0.92, 0.24), (0.86, 0.42)].map(|(l, c)| tinted(l, c)),
            }
        }
    }
}

#[derive(Clone, Copy)]
pub enum Kind {
    Success,
    Warning,
    Danger,
    Info,
}

/// One status colour in its four uses: a fill (a bar, a dot), words on the page, a soft surface
/// (a badge, a notice) and the words on that surface.
pub struct Status {
    pub fill: Color,
    pub text: Color,
    pub surface: Color,
    pub ink: Color,
}

/// Words take a darker step than the fill where the fill would not reach 4.5:1 on the page:
/// light words 4.8:1 or more on paper-50, dark 6:1 or more on graphite-900; ink on its surface 9:1.
pub fn status(dark: bool, kind: Kind) -> Status {
    let (fill, light, night) = match kind {
        // sage 500; 700 100 800 | 300 900 100
        Kind::Success => (
            SAGE_500,
            ["#435942", "#DEF1DB", "#2E3F2C"],
            ["#AEC5AB", SAGE_900, "#DEF1DB"],
        ),
        // amber 400; 600 100 800 | 300 900 100
        Kind::Warning => (
            AMBER_400,
            ["#906102", "#FFE7C8", "#503400"],
            ["#E4B46C", "#332001", "#FFE7C8"],
        ),
        // crimson 600; 600 100 800 | 400 900 100
        Kind::Danger => (
            CRIMSON_600,
            [CRIMSON_600, "#FFE4E1", "#6D1217"],
            ["#F6877F", "#4A0108", "#FFE4E1"],
        ),
        // sky 500; 700 100 800 | 300 900 100
        Kind::Info => (
            SKY_500,
            ["#1E5880", "#DBEEFD", "#093E60"],
            ["#8EC4F2", "#012640", "#DBEEFD"],
        ),
    };
    let [text, surface, ink] = if dark { night } else { light };
    Status {
        fill: c(fill),
        text: c(text),
        surface: c(surface),
        ink: c(ink),
    }
}

/// The ink every see-through neutral (a well, a rule, a hover) is made of.
pub fn base_ink(dark: bool) -> Color {
    c(if dark { PAPER_50 } else { GRAPHITE_900 })
}

/// The colour of every shadow: the theme's own ink on light paper, black on dark.
fn cast(k: &Kit) -> Color {
    if k.dark { Color::BLACK } else { k.c.text_base }
}

/// Match the web's sRGB paper/ink ramp and aurora colour mix.
pub fn mix_srgb(from: Color, to: Color, amount: f32) -> Color {
    let [r, g, b, _] = from.premul_srgb(1.0);
    let [ri, gi, bi, _] = to.premul_srgb(1.0);
    let mix = |from, to| {
        let encoded: f32 = from + (to - from) * amount;
        rune::color::srgb_decode((encoded * 255.0).round() / 255.0)
    };
    Color {
        r: mix(r, ri),
        g: mix(g, gi),
        b: mix(b, bi),
        a: 1.0,
    }
}

/// CSS `color-mix(in oklab, from, to amount)`.
pub fn mix_oklab(from: Color, to: Color, amount: f32) -> Color {
    let [l, a, b, alpha] = from.to_oklab();
    let [tl, ta, tb, _] = to.to_oklab();
    Color::from_oklab([
        l + (tl - l) * amount,
        a + (ta - a) * amount,
        b + (tb - b) * amount,
        alpha,
    ])
}

/// --ui-select-fill: a menu row under the pointer, open, or chosen. Dark glass makes it a grey
/// step up (white 8%); everywhere else it is the key face, --gm-raised-fill.
pub fn lifted_fill(k: &Kit) -> Color {
    if k.dark && !is_clay(k) && !is_solid(k) {
        Color::WHITE.alpha(0.08)
    } else {
        face_fill(k)
    }
}

/// Anything clear at rest under the pointer: a list row, a menu row, a tab, a ghost key. Dark
/// glass steps up to white 8%; everywhere else the ink at 7%, which reads on a light sheet.
pub fn hover_fill(k: &Kit) -> Color {
    if k.dark && !is_clay(k) && !is_solid(k) {
        lifted_fill(k)
    } else {
        k.c.text_base.alpha(0.07)
    }
}

/// A key standing on `face_fill` under the pointer. Dark glass lifts it to the solid
/// neutral-25; a light face is already near white, so it takes a step toward the ink.
pub fn key_hover(k: &Kit) -> Color {
    if k.dark && !is_clay(k) && !is_solid(k) {
        neutral_25(k)
    } else {
        mix_oklab(face_fill(k), k.c.text_base, 0.06)
    }
}

/// A ghost key (the ink at 7%) under the pointer: the ink at 12%.
pub fn ghost_hover(k: &Kit) -> Color {
    k.c.text_base.alpha(0.12)
}

/// The chosen one of a set (a tab, an option, a list row): the accent at 24% with a
/// half-point accent rim drawn inside, so it follows the theme colour and moves nothing. The
/// pointer leaves it as it is.
pub fn chosen(k: &Kit, e: El) -> El {
    let rim = k.c.bg_accent.alpha(0.4);
    e.fill(chosen_fill(k)).hover(chosen_fill(k)).box_shadow(
        contrast_edge(k, k.c.border_active).unwrap_or(rune::Shadow {
            spread: 0.5,
            color: rim,
            inset: true,
            ..Default::default()
        }),
    )
}

/// With increased contrast a control's edge is a full line at 3:1, drawn inside, so nothing moves.
fn contrast_edge(k: &Kit, color: Color) -> Option<rune::Shadow> {
    k.is_increased_contrast().then(|| rune::Shadow {
        spread: 1.0,
        color,
        inset: true,
        ..Default::default()
    })
}

/// A switch, tick box or slider filled with the accent, which may be any colour: with increased
/// contrast it gets the edge a chosen row has.
pub(crate) fn accent_edge(k: &Kit, e: El) -> El {
    contrast_edge(k, k.c.border_active)
        .into_iter()
        .fold(e, El::box_shadow)
}

/// `chosen`'s fill, for a chosen thing that draws its own edge.
pub fn chosen_fill(k: &Kit) -> Color {
    k.c.bg_accent.alpha(selection_alpha(k.dark, k.c.bg_accent))
}

// Keep the usual 24% wash, tapering to 8% for white on a dark surface.
fn selection_alpha(dark: bool, colour: Color) -> f32 {
    if dark {
        0.24 / (3.0 * colour.luminance()).max(1.0)
    } else {
        0.24
    }
}

/// The second line of a row: muted, and the label ink on a chosen glass row.
pub(crate) fn row_caption(k: &Kit, selected: bool) -> Color {
    if selected {
        k.c.text_accent
    } else {
        k.c.text_muted
    }
}

/// A surface the accent marks without choosing it (a badge, a plan, a highlighted card): `under`
/// with 12% of the accent in it.
pub fn accent_wash(k: &Kit, under: Color) -> Color {
    mix_oklab(under, k.c.bg_accent, 0.12)
}

/// --gm-raised-fill, the key face a card or select stands on: the theme's lightest paper, let
/// through in Flow (90% in dark, 48.6% in light), opaque in the solid and clay looks.
pub fn face_fill(k: &Kit) -> Color {
    // `on_face` dims a see-through key's edge with it.
    if is_clay(k) || is_solid(k) || k.is_increased_contrast() {
        neutral_25(k)
    } else {
        neutral_25(k).alpha(if k.dark { 0.9 } else { 0.486 })
    }
}

/// CSS paints an outer box-shadow only outside its box, but Rune also paints it under a
/// see-through fill, which greys the face. A solid fill dimmed to the same alpha keeps the
/// middle clear (rune build.rs `dim_hole`), so the face is drawn that way with its shadows
/// strengthened to match. Call it before adding children: `dim` reaches what is already built.
fn on_face(e: El, fill: Color, shadows: Vec<rune::Shadow>) -> El {
    let a = fill.a;
    if !(0.0..1.0).contains(&a) || a == 0.0 {
        return shadows.into_iter().fold(e, El::box_shadow).fill(fill);
    }
    shadows
        .into_iter()
        .map(|sh| rune::Shadow {
            color: sh.color.alpha((sh.color.a / a).min(1.0)),
            ..sh
        })
        .fold(e, El::box_shadow)
        .fill(fill.alpha(1.0))
        .dim(a)
}

/// `raise` on a see-through face, with no shadow under it (see `on_face`).
pub fn raise_on(k: &Kit, e: El, fill: Color) -> El {
    on_face(e, fill, raise_layers(k))
}

/// `raised` on a see-through face, with no shadow under it (see `on_face`).
pub fn raised_on(k: &Kit, e: El, fill: Color) -> El {
    on_face(e, fill, raised_layers(k))
}

/// The kit has no field for the texture, so a slot nothing here draws carries it.
const SOLID: Color = Color::BLACK;
const CLAY: Color = Color::WHITE;

/// The solid look: opaque paper under flat keys.
pub fn is_solid(k: &Kit) -> bool {
    k.c.std_icon_strong == SOLID
}

/// --gm-raised: what stands on a sheet (a chosen row, a bubble).
fn raised_layers(k: &Kit) -> Vec<rune::Shadow> {
    let sh = |y: f32, blur: f32, spread: f32, color: Color, inset: bool| rune::Shadow {
        y,
        blur,
        spread,
        color,
        inset,
        ..Default::default()
    };
    if is_clay(k) {
        // clay.css --gm-raised: a 2pt base edge and a wide soft shadow.
        return vec![
            sh(2.0, 0.0, 0.0, clay_shade(k).alpha(0.06), false),
            sh(10.0, 28.0, 0.0, clay_shade(k).alpha(0.07), false),
        ];
    }
    if is_solid(k) {
        // tokens.css [data-solid]: a light black shadow and a soft white top line.
        return vec![
            sh(1.0, 2.0, 0.0, Color::BLACK.alpha(0.16), false),
            sh(0.5, 0.0, 0.0, Color::WHITE.alpha(0.14), true),
        ];
    }
    let ink = cast(k);
    let (near, far) = if k.dark { (0.4, 0.6) } else { (0.07, 0.22) };
    let mut layers = vec![
        sh(1.0, 2.0, 0.0, ink.alpha(near), false),
        sh(6.0, 14.0, -8.0, ink.alpha(far), false),
    ];
    if k.dark {
        layers.push(sh(0.5, 0.0, 0.0, Color::WHITE.alpha(0.14), true));
    }
    layers
}

/// Input.css: a field is a well set into the surface, not a key. Hover darkens it, focus rings it.
pub fn well(k: &Kit, field: El, focused: bool) -> El {
    well_state(k, field, Field::new(focused))
}

/// Every search box: the magnifier before the words, the control height, filling its row.
pub fn search(k: &Kit, input: rune_kit::TextInput, focused: bool) -> El {
    well(
        k,
        input
            .leading_icon(&crate::view::icons::SEARCH)
            .height(32.0)
            .width(None)
            .plain()
            .build(k),
        focused,
    )
}

/// What a field is doing, for `well_state`.
#[derive(Clone, Copy, Default)]
pub struct Field {
    pub focused: bool,
    pub invalid: bool,
    pub disabled: bool,
}

impl Field {
    pub fn new(focused: bool) -> Self {
        Self {
            focused,
            ..Self::default()
        }
    }
    pub fn invalid(mut self, on: bool) -> Self {
        self.invalid = on;
        self
    }
    pub fn disabled(mut self, on: bool) -> Self {
        self.disabled = on;
        self
    }
}

/// How far a focused well's ring and halo reach past its box: 1.5 + 3.5.
pub const RING: f32 = 5.0;

/// A scroll view clips what it holds, a focused field's ring included. One whose fields sit
/// flush with its sides reaches out by the ring and pads it back: nothing moves, the ring shows.
/// Only wrap scroll views that sit inside a parent with at least `RING` padding on every side;
/// on an unpadded card edge the negative margins push scrolled content outside the card border.
pub fn ring_room(scroll: El) -> El {
    scroll.mx(-RING).my(-RING).px(RING).py(RING)
}

/// Input.css with every state: the field being typed in is the lit one, white in light and deeper
/// than the rest in dark, with --gm-focus-ring around it; a wrong value keeps the
/// well, tinted with the danger surface and edged in 1pt of red, its ring red when focused;
/// disabled is the bare well, no shadow and no hover (a disabled kit field dims its own text). The
/// shake on turning wrong is left out: Rune's keyframe sequences only carry opacity and scale.
pub fn well_state(k: &Kit, field: El, state: Field) -> El {
    let field = field.radius(crate::theme::radius::MD).pl(2.0);
    // What the ring would cover, for `ui_tests::rings` to see how much of it a scroll view cuts.
    #[cfg(test)]
    let field = field.child(
        rune::el()
            .pin(Some(-RING), Some(-RING), Some(-RING), Some(-RING))
            .key("ring-reach")
            .a11y_hidden(),
    );
    let danger = danger(k);
    let (ring, halo) = if state.invalid {
        (danger, danger.alpha(0.12))
    } else {
        let ring = accent_line(k, k.c.bg_accent);
        (ring, ring.alpha(0.14))
    };
    // Always there, clear until the field has focus. A layer that came and went with focus would
    // renumber what a caller adds after it, and those would be drawn afresh beside their old selves.
    let lit = state.focused && !state.disabled;
    let field = field.child(halo_layer(radius::MD).outline(
        3.5,
        1.5,
        if lit { halo } else { Color::TRANSPARENT },
    ));
    if state.disabled {
        return field.fill(well_fill(k));
    }
    let field = if state.invalid {
        // A well is translucent. Mix the error tint over the opaque sheet
        // so that premultiplied channels do not turn a light field charcoal.
        field.fill(mix_srgb(neutral_25(k), k.c.danger.bg, 0.36))
    } else if state.focused {
        field.fill(if k.dark { SUNKEN_DARK } else { Color::WHITE })
    } else {
        field.fill(well_fill(k))
    }
    .box_shadow(well_shade(k));
    if state.focused {
        field.outline(1.5, 0.0, ring)
    } else if state.invalid {
        field
            .outline(1.0, 0.0, danger.alpha(0.5))
            .hover(hover_fill(k))
    } else {
        field.hover(hover_fill(k))
    }
}

/// SearchField.tsx: Esc with words in the field clears them and goes no further; while IME
/// composition is active, consume Escape without clearing so enclosing modals stay open.
pub fn escape_clears(edit: &mut rune::TextEdit, event: &rune::KeyEvent) -> bool {
    if event.key != rune::Key::Escape {
        return false;
    }
    if edit.preedit().is_some() {
        return true;
    }
    if edit.text.is_empty() {
        return false;
    }
    let focused = edit.focused;
    *edit = rune::TextEdit::new("");
    edit.focused = focused;
    true
}

/// --gm-danger: crimson's words.
pub fn danger(k: &Kit) -> Color {
    k.c.danger.fg
}

/// A pass-through layer over its parent's whole box: no input, nothing for assistive technology.
fn halo_layer(radius: f32) -> El {
    rune::el()
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .radius(radius)
        .a11y_hidden()
}

/// --gm-focus-ring: 1.5pt of the accent around the box and a 5pt halo of it at 14%, shown only
/// for keyboard focus. Rune draws one ring per element, so the halo is the ring of a
/// pass-through child, which shows while its control has focus. `radius` is the control's corner.
pub fn focus_ring(k: &Kit, e: El, radius: f32) -> El {
    e.radius(radius)
        .focus_ring(1.5, 0.0, k.c.border_focus)
        .child(halo_layer(radius).focus_ring(3.5, 1.5, k.c.border_focus.alpha(0.14)))
}

/// [`focus_ring`] as a chain step.
pub trait FocusHalo {
    fn focus_halo(self, k: &Kit, radius: f32) -> El;
}

impl FocusHalo for El {
    fn focus_halo(self, k: &Kit, radius: f32) -> El {
        focus_ring(k, self, radius)
    }
}

/// --ui-raise: a key standing off the surface (slider thumb, select, segmented choice).
pub fn raise(k: &Kit, e: El) -> El {
    raise_layers(k).into_iter().fold(e, El::box_shadow)
}

fn raise_layers(k: &Kit) -> Vec<rune::Shadow> {
    let sh = |x: f32, y: f32, blur: f32, spread: f32, color: Color, inset: bool| rune::Shadow {
        x,
        y,
        blur,
        spread,
        color,
        inset,
    };
    let mut layers = if is_solid(k) {
        // tokens.css [data-solid] --ui-raise.
        vec![
            sh(0.0, 0.5, 0.0, 0.0, Color::WHITE.alpha(0.14), true),
            sh(0.0, 1.0, 2.0, 0.0, Color::BLACK.alpha(0.16), false),
        ]
    } else if k.dark {
        vec![
            sh(0.0, 1.0, 0.0, 0.0, Color::WHITE.alpha(0.14), true),
            sh(0.0, -1.0, 0.0, 0.0, Color::BLACK.alpha(0.3), true),
            sh(0.0, 1.0, 2.0, 0.0, Color::BLACK.alpha(0.4), false),
            sh(0.0, 3.0, 6.0, -2.0, Color::BLACK.alpha(0.5), false),
        ]
    } else {
        let ink = cast(k);
        vec![
            sh(0.0, -1.0, 0.0, 0.0, ink.alpha(0.08), true),
            sh(0.0, 1.0, 1.0, 0.0, ink.alpha(0.08), false),
            sh(0.0, 3.0, 6.0, -2.0, ink.alpha(0.18), false),
        ]
    };
    layers.extend(contrast_edge(k, k.c.border_base));
    layers
}

/// A mark tile's corner radius over its side: a continuous corner reaches 1.53 radii along each
/// side, so at this share the corners meet in the middle of it, as on a phone's home screen icon.
const MARK_TILE_BEND: f32 = 0.327;

/// The key a model provider's mark or an answer's number stands on: a rounded square, slightly domed, set in a shallow
/// rim. The rim is sunk into the page and catches light along its lower lip; the face rises out of
/// it, lit from above.
pub fn mark_tile(k: &Kit, size: f32, mark: El) -> El {
    mark_tile_lit(k, size, mark, false)
}

/// [`mark_tile`], its face in the theme's colour when `lit`: a chosen answer's number.
pub fn mark_tile_lit(k: &Kit, size: f32, mark: El, lit: bool) -> El {
    let ink = cast(k);
    let sh = |y: f32, blur: f32, spread: f32, color: Color, inset: bool| rune::Shadow {
        y,
        blur,
        spread,
        color,
        inset,
        ..Default::default()
    };
    let face = if lit {
        k.c.bg_accent
    } else {
        face_fill(k).alpha(1.0)
    };
    let (seat, faces, lip, cast, light) = if k.dark {
        (
            Color::BLACK.alpha(0.30),
            [
                mix_srgb(face, Color::WHITE, 0.15),
                mix_srgb(face, Color::BLACK, 0.12),
            ],
            [
                sh(1.0, 1.5, 0.0, Color::BLACK.alpha(0.40), true),
                sh(0.75, 0.0, 0.0, Color::WHITE.alpha(0.12), false),
            ],
            [
                sh(0.0, 0.0, 0.5, Color::BLACK.alpha(0.45), false),
                sh(1.5, 2.5, 0.0, Color::BLACK.alpha(0.50), false),
            ],
            [
                sh(1.0, 0.5, 0.0, Color::WHITE.alpha(0.20), true),
                sh(-1.0, 1.0, 0.0, Color::BLACK.alpha(0.28), true),
            ],
        )
    } else {
        (
            ink.alpha(0.055),
            [
                if lit {
                    mix_srgb(face, Color::WHITE, 0.14)
                } else {
                    Color::WHITE
                },
                mix_srgb(face, ink, 0.07),
            ],
            [
                sh(0.75, 1.5, 0.0, ink.alpha(0.14), true),
                sh(0.75, 0.0, 0.0, Color::WHITE.alpha(0.90), false),
            ],
            [
                sh(0.0, 0.0, 0.5, ink.alpha(0.12), false),
                sh(1.5, 2.5, 0.0, ink.alpha(0.20), false),
            ],
            [
                sh(1.0, 0.5, 0.0, Color::WHITE.alpha(0.55), true),
                sh(-1.0, 1.5, 0.0, ink.alpha(0.12), true),
            ],
        )
    };
    let [top, foot] = faces;
    let inner = size - 2.0 * (size * 0.075).round().max(2.0);
    let shape = |e: El, size: f32| {
        e.size(size, size)
            .radius(size * MARK_TILE_BEND)
            .continuous_corners()
    };
    let dome = light
        .into_iter()
        .fold(shape(el().absolute(0.0, 0.0), inner), El::box_shadow);
    let raised = cast
        .into_iter()
        .fold(shape(el(), inner), El::box_shadow)
        .linear_gradient(std::f32::consts::PI, [(0.0, top), (1.0, foot)])
        .center()
        .child(mark)
        .child(dome);
    lip.into_iter()
        .chain(contrast_edge(k, k.c.border_base))
        .fold(shape(el(), size).fill(seat).center(), El::box_shadow)
        .child(raised)
        .a11y_hidden()
}

/// How large a mark is drawn on its tile: 12 at 22, 15 at 28, 17 at 32.
pub fn mark_tile_glyph(size: f32) -> f32 {
    (size * 0.46 + 2.0).round()
}

const DANGER_GHOST_FILL: f32 = 0.12;
const DANGER_GHOST_HOVER: f32 = 0.16;

/// The wash under danger words: the solid red, not the words' own tint, which in dark would lift
/// the ground towards them.
pub fn danger_wash(k: &Kit, alpha: f32) -> Color {
    k.c.danger.border.alpha(alpha)
}

/// --gm-neutral-25: the lightest neutral, a key's face.
pub fn neutral_25(k: &Kit) -> Color {
    k.c.bg_base
}

/// --gm-well-fill and --gm-well, the sunken track a field or slider sits in.
pub fn well_fill(k: &Kit) -> Color {
    if is_clay(k) {
        return k.c.page;
    }
    base_ink(k.dark).alpha(0.05)
}

pub fn well_shade(k: &Kit) -> rune::Shadow {
    let color = if k.dark {
        Color::BLACK.alpha(0.35)
    } else {
        cast(k).alpha(0.1)
    };
    contrast_edge(k, k.c.border_base).unwrap_or(rune::Shadow {
        y: 0.5,
        blur: 1.5,
        color,
        inset: true,
        ..Default::default()
    })
}

/// The floor of a switch's or slider's track in dark: below the card, where `well_fill` is above.
const SUNKEN_DARK: Color = Color {
    a: 0.3,
    ..Color::BLACK
};

/// A groove something slides or fills along: a well whose lower lip catches the light.
pub(crate) fn groove(k: &Kit, e: El) -> El {
    e.fill(if k.dark && !is_clay(k) {
        SUNKEN_DARK
    } else {
        well_fill(k)
    })
    .box_shadow(well_shade(k))
    .box_shadow(lower_lip(if k.dark { 0.1 } else { 0.7 }))
}

fn lower_lip(light: f32) -> rune::Shadow {
    rune::Shadow {
        y: -0.75,
        color: Color::WHITE.alpha(light),
        inset: true,
        ..Default::default()
    }
}

/// The filled part of a groove: a rounded rod of the tone, lit from above.
pub(crate) fn groove_fill(e: El, tone: Color) -> El {
    let sh = |y: f32, blur: f32, color: Color| rune::Shadow {
        y,
        blur,
        color,
        inset: true,
        ..Default::default()
    };
    e.fill(tone)
        .box_shadow(sh(1.0, 0.5, Color::WHITE.alpha(0.36)))
        .box_shadow(sh(-1.0, 1.0, Color::BLACK.alpha(0.2)))
}

/// The key that slides, on a switch or a slider: raised, its face falling away towards the foot.
pub(crate) fn knob(k: &Kit, face: Color) -> El {
    raise(k, el())
        .fill(face)
        .box_shadow(rune::Shadow {
            y: -3.0,
            blur: 5.0,
            color: Color::BLACK.alpha(0.2),
            inset: true,
            ..Default::default()
        })
        .box_shadow(rune::Shadow {
            spread: 0.5,
            color: cast(k).alpha(0.14),
            ..Default::default()
        })
}

/// A form's main key stands off its surface: lit along the top, shaded at the foot. Only a solid
/// fill takes it, since an outer shadow shows through a wash.
pub(crate) fn key_relief(e: El) -> El {
    let sh = |y: f32, blur: f32, spread: f32, color: Color, inset: bool| rune::Shadow {
        y,
        blur,
        spread,
        color,
        inset,
        ..Default::default()
    };
    e.box_shadow(sh(1.0, 0.5, 0.0, Color::WHITE.alpha(0.3), true))
        .box_shadow(sh(-1.5, 1.5, 0.0, Color::BLACK.alpha(0.24), true))
        .box_shadow(sh(0.0, 0.0, 0.5, Color::BLACK.alpha(0.3), false))
        .box_shadow(sh(1.5, 2.5, 0.0, Color::BLACK.alpha(0.26), false))
}

/// What a raised key looks like while held, over its fill and under its words: the light on it
/// goes, and a dark rim takes its place. The key itself is a `press_group`.
pub(crate) fn key_sunk(fill: Color, corner: f32) -> El {
    el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .radius(corner)
        .fill(Color::TRANSPARENT)
        .border(1.0, Color::TRANSPARENT)
        .group_press()
        .press_fill(mix_oklab(fill, Color::BLACK, 0.12))
        .press_border(Color::BLACK.alpha(0.3))
        .a11y_hidden()
}

/// The accent mark pressed into a slider's key.
pub(crate) fn knob_mark(k: &Kit) -> El {
    el().radius(radius::PILL)
        .fill(k.c.bg_accent)
        .box_shadow(rune::Shadow {
            y: 1.0,
            blur: 1.0,
            color: Color::BLACK.alpha(0.3),
            inset: true,
            ..Default::default()
        })
}

/// Switch.css: a 32 × 18 sunken track; on, it fills with the accent and the knob moves 14pt.
/// Takes the builder calls the kit's `Switch` took here, so call sites read the same.
type Handler = std::rc::Rc<dyn Fn(&mut crate::model::State)>;

pub struct Toggle {
    on: bool,
    label: String,
    show_label: bool,
    disabled: bool,
    change: Option<Handler>,
}

impl Toggle {
    pub fn new(on: bool) -> Self {
        Self {
            on,
            label: String::new(),
            show_label: true,
            disabled: false,
            change: None,
        }
    }
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }
    pub fn hide_label(mut self) -> Self {
        self.show_label = false;
        self
    }
    pub fn disabled(mut self, off: bool) -> Self {
        self.disabled = off;
        self
    }
    pub fn on_toggle(mut self, f: impl Fn(&mut crate::model::State) + 'static) -> Self {
        self.change = Some(std::rc::Rc::new(f));
        self
    }
    pub fn build(self, k: &Kit) -> El {
        let control = switch_track(self.on, self.disabled, k);
        let mut root = rune::row()
            .role("switch")
            .label(self.label.clone())
            .checked(self.on)
            .focusable(!self.disabled)
            .disabled(self.disabled)
            .gap(8.0)
            .center_y()
            .focus_halo(
                k,
                if self.show_label {
                    radius::MD
                } else {
                    radius::PILL
                },
            );
        if self.show_label {
            root = root.child(
                rune::text(self.label)
                    .font(font(k, 13.0, 500.0))
                    .color(k.c.text_base)
                    .grow(1.0)
                    .shrink()
                    .wrap_anywhere()
                    .a11y_hidden(),
            );
        }
        root = root.child(control);
        match self.change {
            Some(f) if !self.disabled => root.on_press(move |s: &mut crate::model::State| f(s)),
            _ => root,
        }
    }
}

pub(crate) fn switch_track(on: bool, disabled: bool, k: &Kit) -> El {
    let accent = k.c.bg_accent;
    let track = if on {
        let track = el().fill(accent).box_shadow(rune::Shadow {
            y: 1.0,
            blur: 2.0,
            color: mix_oklab(accent, Color::BLACK, 0.4),
            inset: true,
            ..Default::default()
        });
        accent_edge(k, track)
    } else {
        let ink = cast(k);
        let fill = if k.dark {
            SUNKEN_DARK
        } else {
            base_ink(false).alpha(0.07)
        };
        el().fill(fill)
            .box_shadow(rune::Shadow {
                y: 1.0,
                blur: 3.0,
                color: ink.alpha(if k.dark { 0.5 } else { 0.18 }),
                inset: true,
                ..Default::default()
            })
            .box_shadow(contrast_edge(k, k.c.border_base).unwrap_or(rune::Shadow {
                spread: 0.5,
                color: ink.alpha(0.06),
                inset: true,
                ..Default::default()
            }))
    };
    let track = track.box_shadow(lower_lip(match (on, k.dark) {
        (true, _) => 0.18,
        (false, true) => 0.1,
        (false, false) => 0.7,
    }));
    // Switch.css: the knob slides 14pt on --ui-motion-control; the track's colour changes on
    // --ui-motion-fast.
    // Liquid Glass UI: the knob settles white on either side.
    let knob = knob(k, Color::WHITE)
        .key("thumb")
        .animated_changes()
        .transition(rune::Transition::none())
        .size(18.0, 18.0)
        .absolute(2.0, 2.0)
        .offset(if on { 14.0 } else { 0.0 }, 0.0)
        .offset_motion(crate::view::motion::CONTROL_SPRING)
        .radius(crate::theme::radius::PILL)
        .motion(crate::view::parts::fast());
    // A solid theme can use white for the active track. Keep the thumb
    // white and outline it only when its edge would otherwise disappear.
    let knob = if on && contrast(accent, Color::WHITE) < 3. {
        knob.border(1., accent.mix(Color::BLACK, 0.8))
    } else {
        knob
    };
    track
        .key("control")
        .size(36.0, 22.0)
        .radius(crate::theme::radius::PILL)
        .opacity(if disabled { 0.45 } else { 1.0 })
        .motion(crate::view::parts::fast())
        .child(knob)
        .a11y_hidden()
}

type Press = std::rc::Rc<dyn Fn(&mut crate::model::State, &mut rune::Tx)>;

/// Button.css: a capsule. The kit's variants map to the web's: Neutral is `secondary` (the
/// accent at 28%), Submit `primary`, Ghost* `ghost` (ink at 7%), Danger the red one.
/// Takes the builder calls the kit's `Button` took here, so call sites read the same.
pub struct Button {
    label: String,
    variant: rune_kit::ButtonVariant,
    size: rune_kit::ControlSize,
    disabled: bool,
    loading: bool,
    danger_ink: bool,
    look: Option<Box<dyn FnOnce(TextStyle, Color) -> El>>,
    press: Option<Press>,
}

impl Button {
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            variant: rune_kit::ButtonVariant::Neutral,
            size: rune_kit::ControlSize::Regular,
            disabled: false,
            loading: false,
            danger_ink: false,
            look: None,
            press: None,
        }
    }
    /// Button.css tone="danger" on a ghost: the way into something destructive, the danger ink
    /// over a 12% wash of it. The step that cannot be undone is `ButtonVariant::Danger`.
    pub fn danger_ghost(mut self) -> Self {
        self.variant = rune_kit::ButtonVariant::Ghost;
        self.danger_ink = true;
        self
    }
    /// Submitting: a Spinner in the label's place, so the key keeps its width; `aria-busy`, not
    /// dimmed, and no second press.
    pub fn loading(mut self, on: bool) -> Self {
        self.loading = on;
        self
    }
    pub fn variant(mut self, v: rune_kit::ButtonVariant) -> Self {
        self.variant = v;
        self
    }
    /// The second size, `ControlSize::Mini`: TextLink's capsule (24 high, 12/500) for a key that
    /// shares a line with words or capsules: in a bubble, a banner, a settings row, a heading.
    pub fn compact(self) -> Self {
        self.control_size(rune_kit::ControlSize::Mini)
    }
    pub fn control_size(mut self, size: rune_kit::ControlSize) -> Self {
        self.size = size;
        self
    }
    pub fn disabled(mut self, off: bool) -> Self {
        self.disabled = off;
        self
    }
    pub fn label_with(mut self, f: impl FnOnce(TextStyle, Color) -> El + 'static) -> Self {
        self.look = Some(Box::new(f));
        self
    }
    pub fn on_press(self, f: impl Fn(&mut crate::model::State) + 'static) -> Self {
        self.on_press_tx(move |s, _| f(s))
    }
    pub fn on_press_tx(
        mut self,
        f: impl Fn(&mut crate::model::State, &mut rune::Tx) + 'static,
    ) -> Self {
        self.press = Some(std::rc::Rc::new(f));
        self
    }
    /// A localized action can occupy a whole line in a narrow reply. Let its caption
    /// wrap inside the key only after the row has moved it onto a line of its own.
    pub fn build_wrapped(self, k: &Kit) -> El {
        let label = self.label.clone();
        let py = if self.size == rune_kit::ControlSize::Mini {
            2.0
        } else {
            4.0
        };
        self.label_with(move |style, color| {
            rune::text(label)
                .font(style)
                .color(color)
                .shrink()
                .wrap_anywhere()
                .align(rune::Align::Center)
        })
        .build(k)
        .shrink()
        .py(py)
    }

    pub fn build(self, k: &Kit) -> El {
        self.build_with_corner(k, radius::PILL)
    }

    /// [`Self::build`] for a page beside the chat: a message being typed keeps the keyboard.
    pub(crate) fn build_beside_chat(self, s: &crate::model::State, k: &Kit) -> El {
        crate::view::conversation::goes_on_typing(s, self.build(k))
    }

    pub(crate) fn build_keeps_typing(self, k: &Kit) -> El {
        crate::view::icon_key::keeps_typing(self.build(k), crate::view::quota::PHONE)
    }

    // Full-width option rows share the button behaviour, including keyboard focus.
    pub(crate) fn build_with_corner(self, k: &Kit, corner: f32) -> El {
        use rune_kit::{ButtonVariant as V, ControlSize as Z};
        let ink = k.c.text_base;
        // flow.css: the last step that cannot be undone is one solid red in every theme.
        let danger = c(CRIMSON_600);
        let clay = is_clay(k);
        let compact = self.size == Z::Mini;
        let primary = primary_fill(k);
        let (fill, hover, color) = match self.variant {
            // A pale accent at 45% reads like the Neutral key beside it, so a primary that cannot
            // be pressed is a faded grey key, the same as a disabled Ghost.
            V::Submit | V::Contrast if self.disabled => {
                (ink.alpha(0.07), ghost_hover(k), k.c.text_weak)
            }
            V::Submit | V::Contrast => (
                primary,
                mix_oklab(primary, Color::WHITE, 0.08),
                k.c.submit_fg,
            ),
            V::Danger | V::Warning => (danger, mix_oklab(danger, Color::WHITE, 0.08), Color::WHITE),
            V::Ghost if self.danger_ink => {
                let ink = self::danger(k);
                (
                    danger_wash(k, DANGER_GHOST_FILL),
                    danger_wash(k, DANGER_GHOST_HOVER),
                    ink,
                )
            }
            V::Ghost | V::GhostMuted | V::GhostFaint | V::Outline => {
                (ink.alpha(0.07), ghost_hover(k), k.c.text_weak)
            }
            // TextLink's wash, so the two capsules are one.
            _ if compact => (
                k.c.text_accent.alpha(0.07),
                k.c.text_accent.alpha(0.12),
                k.c.text_accent,
            ),
            _ => (
                k.c.bg_accent.alpha(0.14),
                k.c.bg_accent.alpha(0.24),
                k.c.text_accent,
            ),
        };
        let (h, px, size) = match self.size {
            // A capsule's height, so the key and the capsules beside it read as one line.
            Z::Mini => (24.0, 10.0, 12.0),
            // Liquid Glass UI's rows: 32 compact, 40 standard; nothing in between.
            Z::Small => (32.0, 12.0, 12.0),
            Z::Regular => (32.0, 12.0, 13.0),
            Z::Large | Z::ExtraLarge => (40.0, 14.0, 13.0),
            _ => (32.0, 12.0, 13.0),
        };
        let style = font(k, size, if compact { 500.0 } else { 600.0 });
        let highlight = match self.variant {
            V::Submit | V::Contrast => Some(action_highlight(k)),
            V::Danger | V::Warning => Some(Color::WHITE.alpha(0.1)),
            _ => None,
        };
        let label = match self.look {
            Some(look) => look(style, color),
            None => rune::text(self.label.clone())
                .font(style)
                .color(color)
                .max_lines(1),
        };
        let mut e = rune::row()
            .role("button")
            .label(self.label)
            .focusable(!self.disabled)
            .disabled(self.disabled || self.loading)
            .min_h(h)
            .px(px)
            .gap(if compact { 4.0 } else { 6.0 })
            .center()
            .fill(fill)
            .focus_halo(k, corner);
        if !self.disabled
            && let Some(highlight) = highlight
        {
            // clay.css: the primary key stands on a 3pt base in the deep ink.
            e = if clay && matches!(self.variant, V::Submit | V::Contrast) {
                e.shadow(3.0, 0.0, mix_oklab(primary, Color::BLACK, 0.3))
            } else {
                key_relief(e)
            };
            e = e
                .press_group()
                .child(flow_band_corner(highlight, corner))
                .child(key_sunk(fill, corner));
        }
        e = if self.loading {
            e.child(label.opacity(0.0)).child(
                el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .center()
                    .child(
                        rune_kit::Spinner::new()
                            .size(16.0)
                            .color(color)
                            .build(k)
                            .a11y_hidden(),
                    ),
            )
        } else {
            e.child(label)
        };
        if self.disabled {
            return e.opacity(0.45);
        }
        if self.loading {
            return e;
        }
        e = e.hover(hover);
        match self.press {
            Some(f) => e
                .on_press(move |s: &mut crate::model::State, tx: &mut rune::Tx| f(s, tx))
                .press_scale(0.96)
                .press_motion(
                    crate::view::motion::PRESS,
                    crate::view::motion::CONTROL_SPRING,
                ),
            None => e,
        }
    }
}

/// Use a dedicated action colour as-is. A single accent (a reply card's own) keeps a 20% shade.
pub fn primary_fill(k: &Kit) -> Color {
    let base = k.c.bg_icon_button_contrast;
    if base != k.c.bg_accent {
        return base;
    }
    let shade = if base.luminance() < 0.33 && k.c.submit_fg != Color::BLACK {
        Color::BLACK
    } else {
        Color::WHITE
    };
    mix_oklab(base, shade, 0.2)
}

/// Tint the glint to keep the label legible when hover and highlight overlap.
pub(crate) fn action_highlight(k: &Kit) -> Color {
    let tint = if k.c.submit_fg == Color::WHITE {
        k.c.submit_highlight
    } else {
        Color::WHITE
    };
    tint.alpha(0.06)
}

/// A faint band drifts across a primary key, one tile a loop (9s).
pub(crate) fn flow_band(highlight: Color) -> El {
    flow_band_corner(highlight, radius::PILL)
}

pub(crate) fn flow_band_corner(highlight: Color, corner: f32) -> El {
    use crate::view::motion::{BAND_TILE, band};
    let clear = highlight.alpha(0.0);
    let tile = |_| {
        rune::el().w(BAND_TILE).h_full().linear_gradient(
            std::f32::consts::FRAC_PI_2,
            [(0.25, clear), (0.5, highlight), (0.75, clear)],
        )
    };
    rune::el()
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .clip_rounded(corner)
        .child(
            rune::el().w_full().h_full().clip_x().child(
                rune::row()
                    .absolute(0.0, 0.0)
                    .h_full()
                    .children((0..4).map(tile))
                    .live_offset(&band()),
            ),
        )
        .a11y_hidden()
}

/// Settings groups use one quiet shadow. Reserve raised edges for interactive controls.
pub fn card(k: &Kit) -> El {
    let fill = face_fill(k);
    let group = if is_solid(k) || is_clay(k) {
        raise_on(k, rune::col(), fill)
    } else {
        let ink = if k.dark {
            Color::BLACK.alpha(0.23)
        } else {
            cast(k).alpha(0.09)
        };
        on_face(
            rune::col(),
            fill,
            vec![rune::Shadow {
                y: 1.0,
                blur: 3.0,
                color: ink,
                ..Default::default()
            }],
        )
    };
    group.w_full().radius(crate::theme::radius::MD)
}

/// A block inside a bubble or another card (a reply's figures, form, table, chart or code, an
/// answer to press): a little of the accent, so it parts from what it stands on in the theme's
/// own colour. A second coat marks its head.
pub fn inset_fill(k: &Kit) -> Color {
    k.c.bg_accent.alpha(if k.dark { 0.1 } else { 0.07 })
}

/// [`inset_fill`] on a bubble's face as one opaque colour, for what must cover a line under it.
pub fn inset_paper(k: &Kit) -> Color {
    over(raised_fill(k).alpha(1.0), inset_fill(k))
}

pub fn inset(k: &Kit) -> El {
    let block = rune::col()
        .w_full()
        .radius(crate::theme::radius::MD)
        .fill(inset_fill(k));
    match contrast_edge(k, k.c.border_base) {
        Some(edge) => block.box_shadow(edge),
        None => block,
    }
}

/// --gm-separator: the ink at 10%.
pub fn separator(k: &Kit) -> Color {
    if k.is_increased_contrast() {
        return k.c.border_base;
    }
    if is_solid(k) {
        // An opaque sheet swallows 10%.
        return k.c.text_base.alpha(if k.dark { 0.18 } else { 0.16 });
    }
    base_ink(k.dark).alpha(0.1)
}

/// The outline of a control that mixes its own, or with increased contrast the line that
/// reaches 3:1.
pub(crate) fn control_line(k: &Kit, own: Color) -> Color {
    if k.is_increased_contrast() {
        k.c.border_base
    } else {
        own
    }
}

/// The same for a line in the accent, around a focused or chosen control.
pub(crate) fn accent_line(k: &Kit, own: Color) -> Color {
    if k.is_increased_contrast() {
        k.c.border_focus
    } else {
        own
    }
}

/// A 1pt separator line between rows.
pub fn hairline(k: &Kit) -> El {
    rune::row().w_full().h(1.0).fill(separator(k))
}

/// A 1pt line between two columns of a table, as tall as its row. `reach` carries it over
/// the row's own vertical padding so the lines join from row to row.
pub fn column_rule(k: &Kit, reach: f32) -> El {
    rune::el()
        .w(1.0)
        .self_stretch()
        .my(-reach)
        .fill(separator(k))
        .a11y_hidden()
}

/// --gm-tint: the ink at 4%, a notice's or plain badge's ground.
pub fn tint(k: &Kit) -> Color {
    base_ink(k.dark).alpha(0.04)
}

/// --gm-raised-fill: a bubble's face.
pub fn raised_fill(k: &Kit) -> Color {
    neutral_25(k).alpha(if is_solid(k) {
        1.0
    } else if k.dark {
        0.9
    } else {
        0.94
    })
}

fn accent(k: &mut Kit, color: Color, ink: Color, on_color: Color) {
    k.c.bg_accent = color;
    k.c.submit_highlight = Color::WHITE.alpha(k.c.submit_highlight.a);
    k.c.bg_icon_button_contrast = color;
    k.c.submit_fg = on_color;
    k.c.submit_icon = on_color;
    k.c.text_accent = ink;
    k.c.icon_accent = ink;
    // On dark glass, even the lightest sheet needs a visible focus ring.
    k.c.border_focus = if !k.dark && contrast(color, k.c.bg_base) >= 3.0 {
        color
    } else {
        ink
    };
    k.c.border_active = k.c.border_focus;
    k.c.knob_on = on_color;
    k.c.std_icon_invert = on_color;
}

/// `wash` laid over an opaque `ground`.
pub(crate) fn over(ground: Color, wash: Color) -> Color {
    mix_srgb(ground, wash.alpha(1.0), wash.a)
}

/// The ground `ink` reads worst on. What reads there reads better on the others.
fn hardest(ink: Color, grounds: &[Color]) -> Color {
    let worst = |a: &&Color, b: &&Color| contrast(ink, **a).total_cmp(&contrast(ink, **b));
    *grounds.iter().min_by(worst).unwrap()
}

/// The hardest of the surfaces a look puts words on.
fn hardest_surface(k: &Kit, sheet: Color) -> Color {
    let faces = [face_fill(k), raised_fill(k)].map(|face| face.alpha(1.0));
    hardest(
        k.c.text_base,
        &[k.c.page, sheet, k.c.layer_02, faces[0], faces[1]],
    )
}

/// Small words at 4.5:1 in a well and on a hovered row too, and danger words on their own wash.
fn legible_on_washes(k: &mut Kit, sheet: Color) {
    let ink = k.c.text_base;
    let ground = hardest_surface(k, sheet);
    // `color` moved towards `deep` until it reads on every wash.
    let text = |color: Color, deep: Color, washes: &[Color]| {
        let grounds: Vec<Color> = washes.iter().map(|wash| over(ground, *wash)).collect();
        let washed = hardest(ink, &grounds);
        if contrast(deep, washed) < 4.6 {
            return color;
        }
        mix_for_contrast(color, deep, 0.0, 4.6, washed, washed)
    };
    let coat = inset_fill(k);
    // A block's head wears two coats of it.
    let head = coat.alpha(coat.a * (2.0 - coat.a));
    let mut washes = vec![hover_fill(k), well_fill(k), coat, head];
    k.c.text_muted = text(k.c.text_muted, ink, &washes);
    k.c.text_faint = k.c.text_muted;
    let glyph = text(k.c.icon_base, ink, &washes);
    icons(k, glyph);
    // Secondary words stay a step above the muted ones.
    let step = mix_oklab(k.c.text_muted, ink, 0.25);
    if contrast(step, ground) > contrast(k.c.text_weak, ground) {
        k.c.text_weak = step;
    }
    // A status colour deepens in its own hue: towards the ink it would turn brown.
    let deep = |kind| status(k.dark, kind).ink;
    let (amber, crimson) = (deep(Kind::Warning), deep(Kind::Danger));
    k.c.warning.fg = text(k.c.warning.fg, amber, &washes);
    k.c.warning.icon = k.c.warning.fg;
    // Rune draws the hover wash over the resting fill. Both use the same red.
    let hovered = DANGER_GHOST_FILL + (1.0 - DANGER_GHOST_FILL) * DANGER_GHOST_HOVER;
    washes.push(danger_wash(k, hovered));
    k.c.danger.fg = text(k.c.danger.fg, crimson, &washes);
    // A text link's wash is its own ink, so it moves with the words.
    washes.push(k.c.danger.fg.alpha(0.12));
    k.c.danger.fg = text(k.c.danger.fg, crimson, &washes);
    k.c.danger.icon = k.c.danger.fg;
}

/// The system's "Increase contrast": text at 4.5:1 and lines at 3:1 on every surface of the look,
/// a hovered or chosen row too. The look keeps its ink, accent and surfaces.
fn increase_contrast(k: &mut Kit, sheet: Color) {
    let ink = k.c.text_base;
    let ground = hardest_surface(k, sheet);
    let ground = hardest(ink, &[ground, over(ground, well_fill(k))]);
    *k = k.increased_contrast();
    let washed = hardest(
        ink,
        &[hover_fill(k), ghost_hover(k), chosen_fill(k)].map(|wash| over(ground, wash)),
    );
    let text = |color, step| mix_for_contrast(color, ink, step, 4.55, washed, washed);
    k.c.text_weak = text(k.c.text_weak, 0.5);
    k.c.text_muted = text(k.c.text_muted, 0.0);
    k.c.text_faint = k.c.text_muted;
    let glyph = text(k.c.icon_base, 0.0);
    icons(k, glyph);
    k.c.text_accent = text(k.c.text_accent, 0.0);
    k.c.icon_accent = k.c.text_accent;
    for status in [
        &mut k.c.success,
        &mut k.c.warning,
        &mut k.c.danger,
        &mut k.c.info,
    ] {
        status.fg = text(status.fg, 0.0);
        status.icon = status.fg;
    }
    let line = |color| mix_for_contrast(color, ink, 0.0, 3.05, washed, washed);
    k.c.border_focus = line(k.c.border_focus);
    k.c.border_active = k.c.border_focus;
    k.c.border_base = line(ground);
    k.c.border_muted = k.c.border_base;
    k.c.border_weak = k.c.border_base;
    k.c.border_strong = k.c.border_base;
}

/// Every resting glyph is one colour: size and place tell them apart, not shade.
fn icons(k: &mut Kit, colour: Color) {
    k.c.icon_base = colour;
    k.c.icon_muted = colour;
    k.c.icon_faint = colour;
}

fn contrast(first: Color, second: Color) -> f32 {
    let a = first.luminance();
    let b = second.luminance();
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

pub fn kit(dark: bool) -> Kit {
    themed_kit(dark, &THEMES[0].tones(dark))
}

fn themed_kit(dark: bool, tones: &Tones) -> Kit {
    let mut k = Kit::neutral(dark);
    k.c.page = tones.page;
    k.c.bg_base = tones.face;
    k.c.bg_deep = tones.sheet;
    k.c.layer_01 = tones.sheet.alpha(0.82);
    k.c.layer_02 = tones.layer_02;
    k.c.layer_03 = tones.layer_03;
    k.c.text_base = tones.ink;
    k.c.text_strong = tones.ink;
    k.c.std_text = tones.ink;
    // Two text steps under the ink: secondary and muted (faint is muted).
    k.c.text_weak = tones.weak;
    k.c.text_muted = tones.muted;
    k.c.text_faint = tones.muted;
    icons(&mut k, tones.icon);
    let on_control = if dark { c(GRAPHITE_900) } else { Color::WHITE };
    accent(&mut k, tones.control, tones.label, on_control);
    k.c.bg_icon_button_contrast = tones.action;
    for (kind, slot) in [
        (Kind::Success, &mut k.c.success),
        (Kind::Warning, &mut k.c.warning),
        (Kind::Danger, &mut k.c.danger),
        (Kind::Info, &mut k.c.info),
    ] {
        let tone = status(dark, kind);
        *slot = rune_kit::StateColors {
            bg: tone.surface,
            fg: tone.text,
            border: tone.fill,
            icon: tone.text,
        };
    }
    k.c.border_base = tones.ink.alpha(if dark { 0.13 } else { 0.09 });
    k.c.border_muted = k.c.border_base;
    k.c.border_weak = k.c.border_base;
    k.c.hover = k.c.bg_accent.alpha(if dark { 0.17 } else { 0.07 });
    k.c.pressed = k.c.bg_accent.alpha(0.14);
    k.ty.ui = TextStyle::new(14.0, 400.0).lh(21.0);
    k.ty.ui_compact = TextStyle::new(13.0, 400.0).lh(18.0);
    k
}

#[doc(hidden)]
pub fn for_state(s: &crate::model::State) -> Kit {
    with_system(s, s.dark)
}

fn mix_for_contrast(
    base: Color,
    ink: Color,
    floor_amount: f32,
    min_ratio: f32,
    surface_a: Color,
    surface_b: Color,
) -> Color {
    let min_contrast = |cand: Color| contrast(cand, surface_a).min(contrast(cand, surface_b));
    let initial = if floor_amount == 0.0 {
        base
    } else {
        mix_oklab(base, ink, floor_amount)
    };
    if min_contrast(initial) >= min_ratio {
        return initial;
    }
    if min_contrast(ink) <= min_ratio {
        return ink;
    }
    let (mut lo, mut hi) = (floor_amount, 1.0_f32);
    for _ in 0..10 {
        let mid = 0.5 * (lo + hi);
        if min_contrast(mix_oklab(base, ink, mid)) >= min_ratio {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    mix_oklab(base, ink, hi)
}

/// Complete snapshot of appearance settings shared across `theme` memoization and overlays.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ThemeFingerprint {
    theme_mode: String,
    glass_mode: String,
    colour_theme: String,
    glass_tint_bits: u32,
    font_size_bits: u32,
    ui_size_bits: u32,
}

impl ThemeFingerprint {
    pub(crate) fn of(s: &crate::model::State) -> Self {
        Self {
            theme_mode: s.theme_mode.clone(),
            glass_mode: s.glass_mode.clone(),
            colour_theme: s.colour_theme.clone(),
            glass_tint_bits: s.glass_tint.to_bits(),
            font_size_bits: s.font_size.to_bits(),
            ui_size_bits: s.ui_size.to_bits(),
        }
    }

    pub(crate) fn apply(self, s: &mut crate::model::State) {
        s.theme_mode = self.theme_mode;
        s.glass_mode = self.glass_mode;
        s.colour_theme = self.colour_theme;
        s.glass_tint = f32::from_bits(self.glass_tint_bits);
        s.font_size = f32::from_bits(self.font_size_bits);
        s.ui_size = f32::from_bits(self.ui_size_bits);
    }

    #[inline]
    fn matches_kit(&self, s: &crate::model::State) -> bool {
        self.font_size_bits == s.font_size.to_bits()
            && self.ui_size_bits == s.ui_size.to_bits()
            && self.glass_mode == s.glass_mode
            && self.colour_theme == s.colour_theme
    }
}

const THEME_CACHE_CAP: usize = 4;

/// Dark, zoomed, increased contrast, and the chosen look.
type ThemeCacheKey = (bool, bool, bool, ThemeFingerprint);

thread_local! {
    static THEME_CACHE: std::cell::RefCell<Vec<(ThemeCacheKey, Kit)>> =
        const { std::cell::RefCell::new(Vec::new()) };
    #[cfg(test)]
    static THEME_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) fn clear_cache() {
    THEME_CACHE.with(|cache| cache.borrow_mut().clear());
}

#[cfg(test)]
pub(crate) fn reset_theme_cache_for_test() {
    clear_cache();
    THEME_BUILDS.with(|n| n.set(0));
}

#[cfg(test)]
pub(crate) fn theme_build_count() -> usize {
    THEME_BUILDS.with(std::cell::Cell::get)
}

pub fn with_system(s: &crate::model::State, system_dark: bool) -> Kit {
    with_system_scaled(s, system_dark, true)
}

/// Native overlays and fixed-size desktop pills render at 1x without a canvas `.scale(zoom)`.
pub fn with_system_unscaled(s: &crate::model::State, system_dark: bool) -> Kit {
    with_system_scaled(s, system_dark, false)
}

fn with_system_scaled(s: &crate::model::State, system_dark: bool, zoomed: bool) -> Kit {
    let dark = match s.theme_mode.as_str() {
        "dark" => true,
        "light" => false,
        _ => system_dark,
    };
    let contrast = s.increased_contrast.get();
    THEME_CACHE.with(|cache| {
        let mut entries = cache.borrow_mut();
        if let Some(pos) = entries
            .iter()
            .position(|((cached_dark, cached_zoomed, more, fp), _)| {
                *cached_dark == dark
                    && *cached_zoomed == zoomed
                    && *more == contrast
                    && fp.matches_kit(s)
            })
        {
            if pos != 0 {
                let entry = entries.remove(pos);
                entries.insert(0, entry);
            }
            return entries[0].1.clone();
        }
        drop(entries);
        let built = with_system_uncached(s, dark, zoomed);
        let mut entries = cache.borrow_mut();
        let key = (dark, zoomed, contrast, ThemeFingerprint::of(s));
        entries.insert(0, (key, built.clone()));
        entries.truncate(THEME_CACHE_CAP);
        built
    })
}

fn with_system_uncached(s: &crate::model::State, dark: bool, zoomed: bool) -> Kit {
    #[cfg(test)]
    THEME_BUILDS.with(|n| n.set(n.get() + 1));
    let tones = chosen_theme(s).tones(dark);
    let mut k = themed_kit(dark, &tones);
    match s.glass_mode.as_str() {
        // Opaque paper has no light behind it to part a card from its sheet, so the sheet is a
        // step further from the card.
        "solid" => {
            k.c.std_icon_strong = SOLID;
            let [l, a, b, _] = tones.sheet.to_oklab();
            k.c.bg_deep = Color::from_oklab([l - if dark { 0.045 } else { 0.065 }, a, b, 1.0]);
            k.c.border_base = tones.ink.alpha(if dark { 0.16 } else { 0.14 });
            k.c.border_muted = k.c.border_base;
            k.c.border_weak = k.c.border_base;
        }
        // clay.css: white sheets and soft keys in the accent's hue.
        "clay" => {
            k.c.std_icon_strong = CLAY;
            if !dark {
                k.c.bg_base = Color::WHITE;
            }
            k.c.bg_deep = k.c.bg_base;
            [k.c.layer_01, k.c.layer_02, k.c.layer_03] = tones.clay;
        }
        _ => {}
    }
    let sheet = k.c.bg_deep;
    legible_on_washes(&mut k, sheet);
    if s.increased_contrast.get() {
        increase_contrast(&mut k, sheet);
    }
    let scale = if zoomed {
        (s.font_size / 14.0) / zoom(s)
    } else {
        s.font_size / 14.0
    };
    k.ty.ui = ui(13.0 * scale, 400.0);
    k.ty.ui_medium = ui(13.0 * scale, 500.0);
    k.ty.ui_compact = ui(13.0 * scale, 400.0).lh(16.0 * scale);
    k.ty.small = ui(12.0 * scale, 400.0);
    k.ty.small_medium = ui(12.0 * scale, 500.0);
    k.ty.body = ui(14.0 * scale, 400.0).lh(22.4 * scale);
    k.ty.body_medium = ui(14.0 * scale, 500.0).lh(22.4 * scale);
    k.ty.text_small = ui(13.0 * scale, 400.0);
    k.ty.text_small_medium = ui(13.0 * scale, 500.0);
    k.ty.text_xsmall = ui(12.0 * scale, 400.0);
    k.ty.text_xsmall_medium = ui(12.0 * scale, 500.0);
    k.ty.mono = ui(12.0 * scale, 400.0).mono();
    k
}

pub fn zoom(s: &crate::model::State) -> f32 {
    if s.ui_size.is_finite() {
        s.ui_size
            .clamp(crate::model::UI_SIZE_MIN, crate::model::UI_SIZE_MAX)
            / 100.0
    } else {
        1.0
    }
}

/// Font and interface size remain independent, as in web/preferences.ts.
pub fn font(k: &Kit, size: f32, weight: f32) -> TextStyle {
    ui(line(k, size), weight)
}

pub fn is_clay(k: &Kit) -> bool {
    k.c.std_icon_strong == CLAY
}

/// clay.css's shadow: the warm ink, or black on a dark paper.
fn clay_shade(k: &Kit) -> Color {
    if k.dark { Color::BLACK } else { c("#45423f") }
}

/// clay.css --clay-tint: the soft key under an icon.
pub fn clay_tint(k: &Kit) -> Color {
    k.c.layer_01
}

pub fn title_font(s: &crate::model::State, k: &Kit) -> TextStyle {
    titled(s, k, 17.0)
}

/// A reading card's title (view/reader.rs): the title face one step up, at 20.
pub fn reading_title_font(s: &crate::model::State, k: &Kit) -> TextStyle {
    titled(s, k, 20.0)
}

fn titled(s: &crate::model::State, k: &Kit, size: f32) -> TextStyle {
    // clay.css: --ui-font-title is the UI face.
    if is_clay(k) {
        return font(k, size, 500.0);
    }
    // Geist Serif's Latin over Noto Serif's CJK (scripts/serif-fonts.py): one named family,
    // since Rune falls a named family back to the sans, not to another serif.
    font(k, size, 500.0).family(rune::Family::Named(
        if matches!(s.language.as_str(), "ja" | "zh-Hant") {
            "Genmu Serif JP"
        } else {
            "Genmu Serif SC"
        },
    ))
}

pub fn line(k: &Kit, points: f32) -> f32 {
    points * k.ty.body.size / 14.0
}

/// --ui-radius-lg, a glass surface's corner: 12, and 16 in clay (clay.css).
pub fn glass_radius(s: &crate::model::State) -> f32 {
    if s.glass_mode == "clay" {
        radius::XL
    } else {
        radius::LG
    }
}

/// Height of an island and diameter of its folded icon, in points.
pub(crate) const ISLAND: f32 = 44.0;

/// Keeps the system's Increase contrast and Reduce transparency for the window being drawn.
/// Every root calls it before it builds a kit: a widget can be open without the main window.
pub(crate) fn observe<S>(s: &crate::model::State, cx: &rune::Cx<S>) {
    // macOS puts a material behind one element; Windows 11 puts one behind the whole window,
    // and only where it is running does the page have something to open onto.
    s.desktop_glass.set(
        SEE_THROUGH.load(std::sync::atomic::Ordering::Relaxed)
            && (cfg!(target_os = "macos") || cx.window_backdrop().is_active()),
    );
    s.increased_contrast.set(cx.system_increased_contrast());
    // Android reports whether it can blur windows, which many phones cannot and battery saver
    // turns off. Nobody asked for opaque surfaces there, so the chosen look stays.
    s.reduced_transparency
        .set(!cfg!(target_os = "android") && cx.system_reduced_transparency());
}

/// Either setting asks for opaque surfaces on a plain page, whatever look is chosen.
pub(crate) fn system_opaque(s: &crate::model::State) -> bool {
    s.increased_contrast.get() || s.reduced_transparency.get()
}

/// Only Flow uses an optical surface. Dialog backdrops work across all looks.
pub(crate) fn uses_glass(s: &crate::model::State) -> bool {
    s.glass_mode == "flow" && !system_opaque(s)
}

/// `face_fill` where other words pass under it: closed while surfaces have to be opaque.
pub(crate) fn cover_fill(s: &crate::model::State, k: &Kit) -> Color {
    let face = face_fill(k);
    if system_opaque(s) {
        face.alpha(1.0)
    } else {
        face
    }
}

/// Avoid copying the page into a backdrop texture when no glass will sample it.
pub(crate) fn page_probe(s: &crate::model::State) -> El {
    if uses_glass(s) {
        crate::liquid::page_probe()
    } else {
        el().absolute(0.0, 0.0).a11y_hidden()
    }
}

/// Whether the main window was opened transparent (`app::run`).
static SEE_THROUGH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Where the main window can be opened transparent with the system's material behind it.
pub(crate) fn see_through_supported() -> bool {
    // Known limit: Windows is opt-in. A transparent main window changes how every frame is
    // presented there, and it has not been seen on Windows 11 hardware with this app's frame.
    cfg!(target_os = "macos")
        || (cfg!(windows) && std::env::var_os("GENMUBOT_DESKTOP_GLASS").is_some())
}

pub(crate) fn set_see_through(on: bool) {
    SEE_THROUGH.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Surface `id` is glass onto the desktop behind the window, not onto the page: the Bot list,
/// the owner bar (beside the list, 199, and on its own, 2) and the composer. Words that scroll
/// under the composer stop at its edge.
pub(crate) fn desktop_glass(s: &crate::model::State, id: u32) -> bool {
    matches!(id, 1 | 2 | 4 | 199) && uses_glass(s) && s.desktop_glass.get()
}

/// The first child of a desktop-glass surface: it cuts the page out from under the surface, as
/// the system's material lies behind everything the window draws, then lays the sheet's veil
/// and edge back over the opening.
/// `round` is the surface's corner where it is not `corner(s, id)`.
pub(crate) fn desktop_face(
    s: &crate::model::State,
    k: &Kit,
    id: u32,
    round: Option<f32>,
) -> Option<El> {
    if !desktop_glass(s, id) {
        return None;
    }
    let round = round.unwrap_or_else(|| corner(s, id));
    let cover = || {
        rune::el()
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .radius(round)
    };
    let tint = (s.glass_tint / 100.0).clamp(0.0, 1.0);
    let mut veil = cover().fill(sheet(s, k).alpha(crate::liquid::milk(tint, false)));
    for shadow in sheet_shadows(s, k)
        .into_iter()
        .filter(|shadow| shadow.inset)
    {
        veil = veil.box_shadow(shadow);
    }
    Some(
        cover()
            .a11y_hidden()
            .child(
                cover()
                    .fill(Color::BLACK)
                    .blend_mode(rune::BlendMode::DstOut),
            )
            .child(veil),
    )
}

/// Only macOS can sample other windows behind a detached surface.
pub(crate) fn native_glass(s: &crate::model::State) -> bool {
    cfg!(target_os = "macos") && uses_glass(s)
}

/// Keep text legible over busy content while retaining Flow's tint control.
pub(crate) fn overlay_opacity(tint: f32) -> f32 {
    0.86 + 0.10 * tint
}

/// A detached status strip fills its native bounds, so there is no room for an outer
/// shadow. On macOS the tint lives inside the material as Rune skips its own fill.
pub(crate) fn island_surface(content: El, s: &crate::model::State, k: &Kit) -> El {
    compact_surface(content, s, k, ISLAND / 2.0)
}

pub(crate) fn compact_surface(content: El, s: &crate::model::State, k: &Kit, radius: f32) -> El {
    let outer = rune::col().key("widget-compact").clip_rounded(radius);
    let face = sheet(s, k);
    if !native_glass(s) {
        return outer.fill(face).child(content);
    }
    let tint = (s.glass_tint / 100.0).clamp(0.0, 1.0);
    outer.system_material(rune::SystemMaterial::Glass).child(
        content
            .key("widget-compact-veil")
            .radius(radius)
            .fill(face.alpha(overlay_opacity(tint))),
    )
}

/// A dialog defocuses its parent without changing the material of the dialog itself.
pub(crate) fn shade(e: El, s: &crate::model::State, k: &Kit) -> El {
    // The appearance page changes the look of what is behind it, so that stays in focus: glass
    // made clearer has to be seen getting clearer.
    let blur = if s.panel.as_deref() == Some("appearance") {
        0.0
    } else {
        8.0
    };
    e.backdrop_blur(blur)
        .fill(scrim(s, k))
        .transition(crate::view::motion::backdrop_fade(s))
}

/// The same under every dialog: it is not glass, and one that deepened with the glass opacity
/// made that setting read as a dimmer.
pub fn scrim(_: &crate::model::State, k: &Kit) -> Color {
    if k.dark {
        Color::BLACK.alpha(0.236)
    } else {
        base_ink(false).alpha(0.114)
    }
}

/// What one surface is made of. Every glass piece is the same frosted glass, so the dock, its
/// bookmarks and the keys over the chat read as one material; sheets read at length and cards
/// over the aurora are solid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Material {
    /// Frosted glass reading a blurred backdrop: the lens weight and its bezel in pt.
    Frosted(crate::liquid::Weight, f32),
    Solid,
}

/// Every id `surface` is called with. A new surface gets its own line here: an id missing from
/// the list fails `ui_tests::every_surface_names_its_material`.
pub fn material(id: u32) -> Option<Material> {
    use crate::liquid::Weight::{Composer, Pill, Sheet};
    Some(match id {
        // The Bot list and the owner bar (sidebar.rs), the same glass as the widget panes.
        1 | 2 => Material::Frosted(Sheet, 14.0),
        // The virtual browser indicator above the conversation.
        3 => Material::Frosted(Sheet, 10.0),
        // The composer.
        4 => Material::Frosted(Composer, 12.0),
        // Settings, connections, Bot details, search and the other workbench sheets.
        5 => Material::Solid,
        // A confirmation dialog inside settings.
        7 => Material::Solid,
        // A menu or popover on a solid sheet (the table's, the colour card in Appearance): a lens
        // there shows the screen behind the sheet, not the sheet, so it is the sheet's own paper.
        17 => Material::Solid,
        // The phone's tab bar: the lists scroll under it.
        8 => Material::Frosted(Pill, 11.0),
        // Hover cards (HoverCard.tsx), as thin-edged as a menu.
        9 => Material::Frosted(Sheet, 8.0),
        // Menus and the "move to" submenu (Menu.tsx: --liquid-bezel 8).
        10 | 12 => Material::Frosted(Sheet, 8.0),
        // The widget popup over the chat.
        11 => Material::Frosted(Sheet, 14.0),
        // A dialog stacked on a sheet.
        13 => Material::Solid,
        // The "update needed" and software-update cards over the aurora.
        15 => Material::Solid,
        // The selection toolbar over selected words: solid, as it rises over the solid Profile
        // card and settings too, where a lens would show the screen behind them.
        16 => Material::Solid,
        18 => Material::Frosted(Sheet, 14.0),
        19 => Material::Frosted(Pill, 11.0),
        // The find bar: solid, as the words of the chat run right under what is typed in it.
        20 => Material::Solid,
        // The onboarding appearance form previews its own glass.
        21 => Material::Frosted(Sheet, 14.0),
        // Widget panes in the dock.
        64..=127 => Material::Frosted(Sheet, 14.0),
        // Two side previews and the shortcut being carried to the rail.
        128..=132 => Material::Frosted(Sheet, 8.0),
        // Desktop bookmark rail at 199, restore key at 200.
        // Message tools use MESSAGE_TOOLS plus the entry.
        199.. => Material::Frosted(Pill, 11.0),
        _ => return None,
    })
}

/// The first id of the pills over messages (timeline.rs).
pub const MESSAGE_TOOLS: u32 = 1_000_000;

/// The message action strip lets more of the underlying bubble through.
pub fn clear(id: u32) -> bool {
    id >= MESSAGE_TOOLS
}

/// The glass's own sheet made opaque: what the Bot list, the owner bar, widget panes and the
/// widget tabs stand on.
pub fn sheet(_: &crate::model::State, k: &Kit) -> Color {
    k.c.bg_deep
}

/// A rail tab or its preview. The lens joins them to the rail and draws their edge; where a
/// system setting takes the lens away, a line keeps them apart from the page under them.
pub(crate) fn tab_sheet(e: El, s: &crate::model::State, k: &Kit) -> El {
    let e = e.fill(sheet(s, k)).mark(crate::liquid::BOOKMARK_TAB);
    if system_opaque(s) {
        e.border(0.5, k.c.border_base)
    } else {
        e
    }
}

/// A solid surface: the sheet, so a panel keeps its colour, corner and depth without the lens.
fn solid_face(e: El, s: &crate::model::State, k: &Kit) -> El {
    e.fill(sheet(s, k))
        .border(0.5, k.c.border_base)
        .box_shadow(rune::Shadow {
            y: 24.0,
            blur: 56.0,
            spread: -24.0,
            color: cast(k).alpha(if k.dark { 0.5 } else { 0.28 }),
            ..Default::default()
        })
        .box_shadow(rune::Shadow {
            y: 1.0,
            blur: 2.0,
            color: cast(k).alpha(if k.dark { 0.22 } else { 0.1 }),
            ..Default::default()
        })
}

pub fn surface(e: El, s: &crate::model::State, k: &Kit, id: u32) -> El {
    let kind = material(id);
    debug_assert!(kind.is_some(), "surface {id} has no material");
    let round = corner(s, id);
    let e = e.radius(round);
    let e = if id == 4 && s.composer.focused {
        e.box_shadow(rune::Shadow {
            spread: 1.0,
            color: accent_line(k, k.c.bg_accent.alpha(0.35)),
            ..Default::default()
        })
    } else {
        e
    };
    let ruled = k.is_increased_contrast();
    let (face, needs_rim) = match (s.glass_mode.as_str(), kind) {
        ("clay", _) => (
            e.fill(sheet(s, k))
                .border(if ruled { 0.5 } else { 0.0 }, k.c.border_base)
                .shadow(10.0, 28.0, clay_shade(k).alpha(0.07))
                .shadow(2.0, 0.0, clay_shade(k).alpha(0.06)),
            !ruled,
        ),
        (_, Some(Material::Frosted(weight, bezel))) if uses_glass(s) => {
            (glass_face(e, s, k, id, weight, bezel), true)
        }
        _ => (solid_face(e, s, k), false),
    };
    // The broad contact shadow separates the top and sides too, including on Clay.
    if matches!(id, 5 | 7 | 13 | 15) {
        return face.box_shadow(rune::Shadow {
            y: 3.0,
            blur: 30.0,
            color: cast(k).alpha(if k.dark { 0.36 } else { 0.15 }),
            ..Default::default()
        });
    }
    // A menu or hover card floats over panes of its own colour, a white widget under a white
    // menu: a hairline and a near shadow keep its edge.
    // Glass keeps its lens in its own border field and clay draws no border of its own, so they
    // need the overlay hairline; solid surfaces already draw a 0.5pt border in `solid_face`.
    if matches!(id, 9 | 10 | 12 | 16 | 17 | 20 | 128 | 129 | 132) || id >= MESSAGE_TOOLS {
        let face = face.box_shadow(rune::Shadow {
            y: 6.0,
            blur: 18.0,
            color: cast(k).alpha(if k.dark { 0.45 } else { 0.16 }),
            ..Default::default()
        });
        if needs_rim {
            face.child(
                rune::el()
                    .absolute(0.0, 0.0)
                    .w_full()
                    .h_full()
                    .radius(round)
                    .border(0.5, k.c.border_base)
                    .a11y_hidden(),
            )
        } else {
            face
        }
    } else {
        face
    }
}

/// A surface's corner: a menu's or popover's stays 12 in clay too, so its 8-point rows, 4 in,
/// run concentric with it.
pub fn corner(s: &crate::model::State, id: u32) -> f32 {
    match id {
        3 | 8 | 19 | MESSAGE_TOOLS.. => radius::PILL,
        4 | 21 => radius::XL,
        10 | 12 | 16 | 17 | 20 | 129 | 131 => radius::LG,
        200 => radius::MD,
        _ => glass_radius(s),
    }
}

/// The light on a glass edge: where it falls on the upper left, and where it leaves.
fn glass_edge(s: &crate::model::State, k: &Kit) -> [Color; 2] {
    let [a, b] = flow_light(s).map(|light| mix_oklab(light, Color::WHITE, 0.5));
    if k.dark {
        [a.alpha(0.34), b.alpha(0.20)]
    } else {
        [Color::WHITE.alpha(0.95), Color::WHITE.alpha(0.55)]
    }
}

fn glass_face(
    e: El,
    s: &crate::model::State,
    k: &Kit,
    id: u32,
    weight: crate::liquid::Weight,
    bezel: f32,
) -> El {
    if desktop_glass(s, id) {
        // `desktop_face` draws the veil and the edge over the opening; the cast shadows stay here.
        let mut glass = if cfg!(target_os = "macos") {
            e.system_material(rune::SystemMaterial::Popover)
        } else {
            e
        };
        for shadow in sheet_shadows(s, k)
            .into_iter()
            .filter(|shadow| !shadow.inset)
        {
            glass = glass.box_shadow(shadow);
        }
        return glass;
    }
    let tint = (s.glass_tint / 100.0).clamp(0.0, 1.0);
    let mut glass = crate::liquid::slot(e, id, weight, tint).effect_data([-1.0, bezel, 0.0, tint]);
    // The rail's rim and shadow follow the joined outline in the lens itself.
    if id == crate::liquid::BOOKMARK_RAIL {
        return glass;
    }
    // Glass.css: the floating keys and the composer.
    if matches!(id, 3 | 4 | 19 | 200..MESSAGE_TOOLS) {
        glass = glass.on_hover_change(move |s: &mut crate::model::State, hovered, tx| {
            s.motion.hover_glass(id, hovered, tx);
        });
    }
    if id == 4 && s.composer.focused {
        // Composer.css replaces the resting elevation while the textarea has focus.
        for shadow in [
            rune::Shadow {
                blur: 14.0,
                spread: 1.0,
                color: Color::WHITE.alpha(if k.dark { 0.03 } else { 0.30 }),
                inset: true,
                ..Default::default()
            },
            rune::Shadow {
                y: 18.0,
                blur: 44.0,
                spread: -18.0,
                color: cast(k).alpha(0.30),
                ..Default::default()
            },
            rune::Shadow {
                x: 0.75,
                y: 0.75,
                blur: 0.75,
                color: glass_edge(s, k)[0],
                inset: true,
                ..Default::default()
            },
        ] {
            glass = glass.box_shadow(shadow);
        }
        return glass;
    }
    for shadow in sheet_shadows(s, k) {
        glass = glass.box_shadow(shadow);
    }
    glass
}

/// A glass sheet's shadows, back to front: its glow, the two it casts, its depth and its edge.
fn sheet_shadows(s: &crate::model::State, k: &Kit) -> [rune::Shadow; 6] {
    let [falls, leaves] = glass_edge(s, k);
    // Glass.css lists shadows topmost first. Rune paints them back to front.
    let depth = if k.dark {
        Color::BLACK.alpha(0.55)
    } else {
        cast(k).alpha(0.16)
    };
    [
        (
            0.0,
            0.0,
            14.0,
            1.0,
            Color::WHITE.alpha(if k.dark { 0.03 } else { 0.30 }),
            true,
        ),
        (0.0, 24.0, 56.0, -24.0, cast(k).alpha(0.50), false),
        (0.0, 1.0, 2.0, 0.0, cast(k).alpha(0.22), false),
        (0.0, 0.0, 22.0, -8.0, depth, true),
        // The polished edge: white where the page's light falls on it, the theme's second light
        // where it leaves.
        (-0.75, -0.75, 0.75, 0.0, leaves, true),
        (0.75, 0.75, 0.75, 0.0, falls, true),
    ]
    .map(|(x, y, blur, spread, color, inset)| rune::Shadow {
        x,
        y,
        blur,
        spread,
        color,
        inset,
    })
}

/// The colours of the page's corner light.
pub fn flow_light(s: &crate::model::State) -> [Color; 2] {
    chosen_theme(s).light_tones()
}

/// Keep the same backdrop under panels whether they live on the workbench or in their own window.
pub(crate) fn desktop_canvas(
    canvas: El,
    s: &crate::model::State,
    k: &Kit,
    [width, height]: [f32; 2],
) -> El {
    canvas
        .fill(k.c.page)
        .child(aurora(s, k, width, height))
        .child(page_probe(s).key("page"))
}

pub fn aurora(s: &crate::model::State, k: &Kit, width: f32, height: f32) -> El {
    let mut layers = el()
        .key("aurora")
        .absolute(0.0, 0.0)
        .size(width, height)
        .clip_rounded(0.0);
    let background = (s.glass_mode != "solid" && !system_opaque(s))
        .then(|| crate::view::bot_details::background::selected(s))
        .flatten();
    if let Some(pixels) = background {
        layers = layers.child(
            el().key("bot-chat-background")
                .absolute(0.0, 0.0)
                .size(width, height)
                .pixels_fit(pixels, rune::SurfaceFit::Fill)
                .a11y_hidden(),
        );
    }
    if !uses_glass(s) {
        return layers;
    }
    // Fixed, feathered corners keep colour out of the reading area at any aspect ratio.
    // Keep the clock below even on plain paper: glass edges share its paint cadence.
    {
        let [a, b] = flow_light(s);
        let (w, h) = (width * 0.60, height * 0.82);
        let strength = if k.c.page.luminance() < 0.27 {
            0.15
        } else {
            0.24
        } * if background.is_some() { 0.6 } else { 1.0 };
        for (i, colour) in [a, b].into_iter().enumerate() {
            let corner = i as f32;
            layers = layers.child(
                el().key(format!("aurora-{i}"))
                    .absolute((width - w) * corner, (height - h) * corner)
                    .size(w, h)
                    .radial_gradient(
                        [corner, corner],
                        [w, h],
                        [
                            (0.0, colour.alpha(strength)),
                            (0.48, colour.alpha(strength * 0.46)),
                            (0.80, colour.alpha(strength * 0.08)),
                            (1.0, colour.alpha(0.0)),
                        ],
                    )
                    .live_opacity(&s.motion.glow[i]),
            );
        }
    }
    layers.child(
        el().key(s.motion.trigger_key())
            .absolute(0.0, 0.0)
            .size(1.0, 1.0)
            // Glass edges still need a paint subscription when no tint is selected.
            .live_opacity(&s.motion.glow[0])
            .on_layout_tx(|_: &mut crate::model::State, _, tx| {
                tx.wake_after(std::time::Duration::ZERO);
                tx.live_only();
            }),
    )
}

/// style.css: interface text at line height 1.4 (long text sets its own 1.6).
pub fn ui(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight).lh(size * 1.4)
}

/// `font-variant-numeric: tabular-nums`, for numbers read against each other.
pub fn tnum(style: TextStyle) -> TextStyle {
    style.features("'tnum' 1")
}

pub fn tr(key: &str) -> String {
    genmubot_client_core::i18n::t(key, &[])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::State;
    use rune::{Cx, Env, Runtime, col};

    /// Every theme, and colours an owner could pick, in the three textures, light and dark.
    fn every_look() -> impl Iterator<Item = (String, Box<State>, bool)> {
        let own = [
            "#3a4fd1", "#e0a23b", "#c23b3b", "#f0ff96", "#ff0055", "#777777", "#000000", "#ffffff",
        ];
        let themes = THEMES.map(|theme| theme.id);
        ["flow", "solid", "clay"]
            .into_iter()
            .flat_map(move |texture| {
                themes.into_iter().chain(own).flat_map(move |id| {
                    [false, true].map(|dark| {
                        let mut s = Box::<State>::default();
                        s.glass_mode = texture.into();
                        s.colour_theme = id.into();
                        (format!("{texture} {id} dark={dark}"), s, dark)
                    })
                })
            })
    }

    /// The page is cut out only where a material lies behind it: under the list, the owner bar
    /// and the composer, in a window opened see-through, while the look is glass. A picture or a test has no desktop.
    #[test]
    fn the_list_the_owner_bar_and_the_composer_open_onto_the_desktop() {
        let k = with_system(&State::default(), false);
        let mut s = Box::<State>::default();
        assert!(!desktop_glass(&s, 1) && desktop_face(&s, &k, 1, None).is_none());
        s.desktop_glass.set(true);
        for id in [1, 2, 4, 199] {
            assert!(
                desktop_glass(&s, id) && desktop_face(&s, &k, id, None).is_some(),
                "surface {id}"
            );
        }
        // A menu, a hover card and the panel beside the chat keep the page behind them.
        for id in [9, 10, 18] {
            assert!(!desktop_glass(&s, id), "surface {id}");
        }
        s.reduced_transparency.set(true);
        assert!(
            !desktop_glass(&s, 1),
            "the system asked for opaque surfaces"
        );
        s.reduced_transparency.set(false);
        for texture in ["solid", "clay"] {
            s.glass_mode = texture.into();
            assert!(!desktop_glass(&s, 1), "{texture}");
        }
    }

    /// A menu's rows, 4 in, have the menu's corner less 4 in every look, clay
    /// included, where sheets keep their 16.
    #[test]
    fn menu_rows_run_concentric_with_the_menu_in_every_look() {
        for mode in ["flow", "solid", "clay"] {
            let s = State {
                glass_mode: mode.into(),
                ..State::default()
            };
            for id in [10, 12, 16, 17, 20] {
                assert_eq!(corner(&s, id) - 4.0, radius::MD, "{mode} surface {id}");
            }
        }
        let clay = State {
            glass_mode: "clay".into(),
            ..State::default()
        };
        assert_eq!(corner(&clay, 5), radius::XL);
    }

    #[test]
    fn each_surface_paints_the_same_corners_as_its_clip_and_rim() {
        for mode in ["flow", "solid", "clay"] {
            let s = State {
                glass_mode: mode.into(),
                ..State::default()
            };
            let k = with_system(&s, false);
            let panel = if mode == "clay" {
                radius::XL
            } else {
                radius::LG
            };
            for (ids, expected) in [
                (
                    &[1, 2, 5, 7, 9, 11, 13, 15, 18, 64, 127, 128, 132, 199][..],
                    panel,
                ),
                (&[10, 12, 16, 17, 20, 129, 131], radius::LG),
                (&[4, 21], radius::XL),
                (&[3, 8, 19, MESSAGE_TOOLS], radius::PILL),
                (&[200], radius::MD),
            ] {
                for &id in ids {
                    let face = surface(el(), &s, &k, id);
                    assert_eq!(face.vis.radii(), [expected; 4], "{mode} surface {id}");
                    assert_eq!(corner(&s, id), expected, "{mode} clip {id}");
                    for rim in &face.children {
                        assert_eq!(rim.vis.radii(), [expected; 4], "{mode} rim {id}");
                    }
                }
            }
        }
    }

    #[test]
    fn controls_and_focus_halos_have_the_same_shape() {
        let k = kit(false);
        for r in [radius::XS, radius::SM, radius::MD, radius::PILL] {
            let button = focus_ring(&k, el().hover(hover_fill(&k)), r);
            assert_eq!(button.vis.radii(), [r; 4]);
            assert_eq!(button.children[0].vis.radii(), [r; 4]);
        }
    }

    /// Glass shows the page's light in every theme, in the theme's own hue, and its edge catches
    /// more light than its body.
    #[test]
    fn every_theme_lights_its_glass() {
        for (look, s, dark) in every_look() {
            let k = with_system(&s, dark);
            let [near, _] = flow_light(&s);
            let grey = colour_theme_of(&s.colour_theme).accent[1] < 0.02;
            let chroma = |c: Color| {
                let [_, a, b, _] = c.to_oklab();
                a.hypot(b)
            };
            assert_eq!(chroma(near) < 0.02, grey, "{look}");
            let [falls, leaves] = glass_edge(&s, &k);
            assert!(falls.a > leaves.a && leaves.a >= 0.2, "{look}");
            assert!(falls.luminance() > k.c.page.luminance(), "{look}");
        }
    }

    /// One choice moves the paper, the words, the icons, the keys and the switches together, and
    /// every resting icon has the one colour.
    #[test]
    fn a_theme_changes_every_colour_at_once_and_has_one_icon_colour() {
        for (look, s, dark) in every_look() {
            let k = with_system(&s, dark);
            assert_eq!(k.dark, dark, "{look}");
            assert_eq!(k.c.icon_base, k.c.icon_muted, "{look}");
            assert_eq!(k.c.icon_base, k.c.icon_faint, "{look}");
            if ["teal", "graphite", "#777777", "#000000", "#ffffff"]
                .contains(&s.colour_theme.as_str())
            {
                continue;
            }
            let first = State {
                glass_mode: s.glass_mode.clone(),
                ..State::default()
            };
            let first = with_system(&first, dark);
            for (name, a, b) in [
                ("page", k.c.page, first.c.page),
                ("ink", k.c.text_base, first.c.text_base),
                ("icon", k.c.icon_base, first.c.icon_base),
                ("control", k.c.bg_accent, first.c.bg_accent),
                ("key", primary_fill(&k), primary_fill(&first)),
            ] {
                assert_ne!(a, b, "{look} {name}");
            }
        }
    }

    #[test]
    fn an_unknown_theme_is_the_first_one_and_a_colour_makes_its_own() {
        assert_eq!(colour_theme_of("gone").id, "teal");
        assert_eq!(colour_theme_of("#12").id, "teal");
        assert_eq!(colour_theme_of("#7a26d9").id, "custom");
        let grey = colour_theme_of("#808080").tones(false).control;
        assert!(
            (grey.r - grey.b).abs() < 0.01,
            "grey stays grey: {}",
            grey.hex()
        );
    }

    #[test]
    fn every_theme_keeps_actions_icons_and_selected_labels_legible() {
        for (look, s, dark) in every_look() {
            let k = with_system(&s, dark);
            let c = &k.c;
            let button = primary_fill(&k);
            let check = |name: &str, fg, bg, floor| {
                let ratio = contrast(fg, bg);
                assert!(ratio >= floor, "{look}: {name}: {ratio}");
            };
            check("accent", c.submit_fg, c.bg_accent, 4.5);
            check("switch thumb", Color::WHITE, c.bg_accent, 3.0);
            check("slider mark", c.knob_on, c.bg_accent, 3.0);
            let shine = action_highlight(&k);
            for fill in [button, mix_oklab(button, Color::WHITE, 0.08)] {
                check("submit", c.submit_fg, fill, 4.5);
                // Even the brightest part of the moving band can cross the label on hover.
                for peak in [
                    mix_srgb(fill, shine.alpha(1.0), shine.a),
                    fill.mix(shine.alpha(1.0), shine.a),
                ] {
                    check("submit highlight", c.submit_fg, peak, 4.5);
                }
            }
            let amount = chosen_fill(&k).a;
            for bg in [c.page, sheet(&s, &k), face_fill(&k).alpha(1.0)] {
                check("body", c.text_base, bg, 4.5);
                check("secondary", row_caption(&k, false), bg, 4.5);
                check("muted", c.text_muted, bg, 4.5);
                check("icon", c.icon_base, bg, 4.5);
                check("focus", c.border_focus, bg, 3.0);
                check("button", button, bg, 3.0);
                // The native render targets can blend a translucent row in either colour space.
                for selected in [
                    bg.mix(c.bg_accent, amount),
                    mix_srgb(bg, c.bg_accent, amount),
                ] {
                    check("selected title", c.text_base, selected, 4.5);
                    check("selected label", c.text_accent, selected, 4.5);
                    check("selected preview", row_caption(&k, true), selected, 4.5);
                }
            }
        }
    }

    fn material_view(s: &State, _: &mut Cx<State>) -> El {
        let k = with_system(s, false);
        col()
            .padding(20.0)
            .gap(20.0)
            .child(
                surface(
                    col().child(
                        rune::text_input(&s.composer, k.ty.body)
                            .key("field")
                            .size(260.0, 44.0)
                            .on_edit(|s: &mut State| &mut s.composer),
                    ),
                    s,
                    &k,
                    4,
                )
                .key("material"),
            )
            .child(el().key("other").size(80.0, 30.0).focusable(true))
    }

    #[test]
    fn composer_focus_changes_elevation_and_clay_is_an_opaque_unfiltered_sheet() {
        let s = State {
            composer: rune::TextEdit::new("保留草稿"),
            ..State::default()
        };
        let mut rt = Runtime::new(s, material_view, (400.0, 200.0), Env::new(false, 1.0));
        rt.set_system_reduced_motion(true);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let resting = rt.presented_pose("material").unwrap().shadows().len();
        let (x, y) = rt.find("field").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.state.composer.focused);
        let focused = rt.presented_pose("material").unwrap();
        assert_ne!(focused.shadows().len(), resting);
        assert!(!focused.moving());
        assert!(
            focused
                .shadows()
                .iter()
                .any(|shadow| !shadow.inset && shadow.spread > 0.0)
        );
        let (x, y) = rt.find("other").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(!rt.state.composer.focused);
        assert_eq!(
            rt.presented_pose("material").unwrap().shadows().len(),
            resting
        );
        rt.update(|s, _| s.glass_mode = "clay".into());
        rt.frame(0.0);
        // Rune keeps paint crossfades under reduced motion; inspect the final material,
        // after the old optical slot's transparent fill has changed to the clay sheet.
        rt.settle_all();
        rt.frame(0.0);
        let material = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("material"))
            .unwrap();
        assert_eq!(material.fill, Color::WHITE);
        assert!(
            !rt.instances
                .iter()
                .any(|i| i.params[1] == rune::render::KIND_EFFECT)
        );
        assert_eq!(rt.state.composer.text, "保留草稿");
    }

    #[test]
    fn a_solid_surface_keeps_the_theme_and_its_cards_are_lighter_than_the_page() {
        let s = State {
            glass_mode: "solid".into(),
            colour_theme: "pine".into(),
            ..State::default()
        };
        for dark in [false, true] {
            let k = with_system(&s, dark);
            assert!(is_solid(&k));
            assert!(k.c.bg_base.luminance() > k.c.page.luminance());
            assert_eq!(k.c.bg_accent, colour_theme_of("pine").tones(dark).control);
        }
    }

    #[test]
    fn cards_and_lines_stand_out_on_every_solid_paper() {
        for (look, s, dark) in every_look().filter(|(_, s, _)| s.glass_mode == "solid") {
            let k = with_system(&s, dark);
            let (sheet, card, line) = (sheet(&s, &k), face_fill(&k), separator(&k));
            let on_card = mix_srgb(card, line.alpha(1.0), line.a);
            let ratio = contrast(card, sheet);
            assert!(ratio >= 1.15, "{look}: card on sheet {ratio}");
            let ratio = contrast(on_card, card);
            assert!(ratio >= 1.25, "{look}: line on card {ratio}");
            for bg in [card, sheet] {
                assert!(contrast(k.c.text_base, bg) >= 7.0, "{look}: ink");
            }
        }
    }

    #[test]
    fn fixed_panels_are_opaque_and_only_floating_surfaces_keep_lenses() {
        fn panel_view(s: &State, _: &mut Cx<State>) -> El {
            let k = with_system(s, s.dark);
            col().children(
                [5, 7, 13, 15, 17]
                    .map(|id| surface(el().key(format!("panel-{id}")).size(40.0, 20.0), s, &k, id)),
            )
        }
        for mode in ["flow", "solid", "clay"] {
            for theme in ["light", "dark"] {
                let s = State {
                    glass_mode: mode.into(),
                    colour_theme: "indigo".into(),
                    dark: theme == "dark",
                    theme_mode: theme.into(),
                    ..State::default()
                };
                let mut rt = Runtime::new(s, panel_view, (400.0, 240.0), Env::new(false, 1.0));
                rt.frame(0.0);
                rt.settle_all();
                rt.frame(0.0);
                let panels = rt
                    .elements()
                    .into_iter()
                    .filter(|e| {
                        e.key
                            .as_deref()
                            .is_some_and(|key| key.starts_with("panel-"))
                    })
                    .collect::<Vec<_>>();
                assert_eq!(panels.len(), 5);
                assert!(panels.iter().all(|e| e.fill.a == 1.0), "{mode}/{theme}");
                assert!(
                    !rt.instances
                        .iter()
                        .any(|i| i.params[1] == rune::render::KIND_EFFECT),
                    "{mode}/{theme}"
                );
            }
        }
        // The existing composer fixture must still produce a real optical slot.
        let mut rt = Runtime::new(
            State::default(),
            material_view,
            (400.0, 200.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(
            rt.instances
                .iter()
                .any(|i| i.params[1] == rune::render::KIND_EFFECT)
        );
    }

    #[test]
    fn reply_card_switch_keeps_a_white_thumb_visible_on_pale_tracks() {
        fn view(_: &State, _: &mut Cx<State>) -> El {
            let mut k = kit(true);
            col().children(
                [Color::WHITE, c("#98d7ec"), c("#30355d")]
                    .into_iter()
                    .enumerate()
                    .map(|(i, ink)| {
                        k.c.bg_accent = ink;
                        Toggle::new(true)
                            .hide_label()
                            .build(&k)
                            .key(format!("switch-{i}"))
                    }),
            )
        }
        let mut rt = Runtime::new(State::default(), view, (320., 240.), Env::new(true, 1.));
        rt.frame(0.);
        let elements = rt.elements();
        let thumbs: Vec<_> = elements
            .iter()
            .filter(|e| e.key.as_deref() == Some("thumb"))
            .collect();
        assert_eq!(thumbs.len(), 3);
        for (i, thumb) in thumbs.iter().enumerate() {
            assert_eq!(thumb.fill, Color::WHITE);
            let track = elements
                .iter()
                .find(|e| e.key.as_deref() == Some("control") && thumb.path.starts_with(&e.path))
                .unwrap();
            assert!(contrast(thumb.border_color.unwrap_or(thumb.fill), track.fill) >= 3.);
            assert_eq!(thumb.border_color.is_some(), i < 2);
        }
    }

    #[test]
    fn sidebar_check_results_and_code_labels_meet_text_contrast() {
        for dark in [false, true] {
            let k = kit(dark);
            let panel = k.c.bg_deep;
            for color in [k.c.danger.fg, k.c.success.fg] {
                assert!(contrast(color, panel) >= 4.5, "dark={dark}, {color:?}");
            }
            let well = mix_srgb(panel, k.c.text_base, 0.05);
            assert!(contrast(k.c.text_weak, well) >= 4.5);
        }
    }

    #[test]
    fn invalid_field_ink_meets_contrast_on_both_sheets() {
        for dark in [false, true] {
            let mut rt = Runtime::new(
                dark,
                |dark, _| {
                    well_state(
                        &kit(*dark),
                        col().key("field"),
                        Field::new(false).invalid(true),
                    )
                },
                (200., 32.),
                Env::new(dark, 1.0),
            );
            rt.frame(0.);
            let field = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("field"))
                .unwrap();
            let ratio = contrast(kit(dark).c.danger.fg, field.fill);
            assert!(ratio >= 4.5, "dark={dark}, contrast={ratio}");
        }
    }

    #[test]
    fn small_words_stay_legible_in_wells_and_on_hovered_and_danger_washes() {
        for (look, s, dark) in every_look() {
            let k = with_system(&s, dark);
            let c = &k.c;
            let panel = sheet(&s, &k);
            for ground in [
                c.page,
                panel,
                c.layer_02,
                over(panel, face_fill(&k)),
                over(c.page, raised_fill(&k)),
            ] {
                let check = |name, fg, wash| {
                    let ratio = contrast(fg, over(ground, wash));
                    assert!(ratio >= 4.5, "{look} {name} {ratio}");
                };
                for wash in [
                    Color::TRANSPARENT,
                    well_fill(&k),
                    hover_fill(&k),
                    inset_fill(&k),
                    inset_fill(&k).alpha(inset_fill(&k).a * 1.9),
                ] {
                    check("muted", c.text_muted, wash);
                    check("secondary", c.text_weak, wash);
                    check("warning", c.warning.fg, wash);
                    check("danger", danger(&k), wash);
                }
                for wash in [
                    danger_wash(&k, 0.12),
                    danger_wash(&k, 0.16),
                    danger(&k).alpha(0.12),
                ] {
                    check("danger on its wash", danger(&k), wash);
                }
                let idle = over(ground, danger_wash(&k, DANGER_GHOST_FILL));
                let hovered = over(idle, danger_wash(&k, DANGER_GHOST_HOVER));
                let ratio = contrast(danger(&k), hovered);
                assert!(ratio >= 4.5, "{look} hovered danger key {ratio}");
            }
            assert_ne!(c.text_muted, c.text_base, "muted stays a step of its own");
            assert!(
                contrast(c.text_weak, panel) > contrast(c.text_muted, panel),
                "{look}: secondary reads above muted"
            );
            let red = danger(&k);
            assert!(red.r > 1.2 * red.g, "danger stays red");
        }
    }

    #[test]
    fn increased_contrast_keeps_text_at_4_5_and_lines_at_3_on_every_surface_and_hovered_row() {
        for (look, s, dark) in every_look() {
            let plain = with_system(&s, dark);
            s.increased_contrast.set(true);
            let k = with_system(&s, dark);
            let c = &k.c;
            assert_eq!(
                (c.page, c.text_base, c.bg_accent, k.dark),
                (
                    plain.c.page,
                    plain.c.text_base,
                    plain.c.bg_accent,
                    plain.dark
                ),
                "the look itself stays"
            );
            let over = |bg: Color, wash: Color| mix_srgb(bg, wash.alpha(1.0), wash.a);
            let panel = sheet(&s, &k);
            let well = over(panel, well_fill(&k));
            for ground in [
                c.page,
                panel,
                well,
                c.layer_02,
                over(panel, face_fill(&k)),
                over(c.page, raised_fill(&k)),
            ] {
                let check = |name, fg, bg, floor| {
                    let ratio = contrast(over(bg, fg), bg);
                    assert!(ratio >= floor, "{look} {name} {ratio}");
                };
                for wash in [Color::TRANSPARENT, hover_fill(&k), chosen_fill(&k)] {
                    let bg = over(ground, wash);
                    check("line", separator(&k), bg, 3.0);
                    check("border", c.border_base, bg, 3.0);
                    check("strong border", c.border_strong, bg, 3.0);
                    check("focus ring", c.border_focus, bg, 3.0);
                    check("chosen rim", c.border_active, bg, 3.0);
                    if ground == well && contrast(c.text_base, bg) < 4.55 {
                        continue; // The ink itself gives out there.
                    }
                    check("muted", c.text_muted, bg, 4.5);
                    check("secondary", c.text_weak, bg, 4.5);
                    check("label", c.text_accent, bg, 4.5);
                    check("danger", danger(&k), bg, 4.5);
                    check("warning", c.warning.fg, bg, 4.5);
                    check("success", c.success.fg, bg, 4.5);
                    check("info", c.info.fg, bg, 4.5);
                }
            }
            // A key's soft shadow and a field's sunken edge are ruled as well.
            let edges = |k: &Kit| {
                let raised = raise_layers(k).pop().unwrap();
                [raised, well_shade(k)].map(|edge| edge.color == k.c.border_base)
            };
            assert_eq!((edges(&plain), edges(&k)), ([false; 2], [true; 2]));
            assert_eq!(face_fill(&k).a, 1.0, "a see-through key would dim its edge");
            s.increased_contrast.set(false);
            let off = with_system(&s, dark);
            assert_eq!(format!("{:?}", off.c), format!("{:?}", plain.c));
        }
    }

    /// The accent may be any colour: indigo on the dark panel is 1.65:1.
    #[test]
    fn increased_contrast_draws_a_full_line_around_controls_in_every_state() {
        const ROW: f32 = 60.0;
        const KNOB: f32 = 18.0;
        fn view(s: &State, cx: &mut Cx<State>) -> El {
            observe(s, cx);
            let k = with_system(s, true);
            let plain = || el().size(80.0, 30.0);
            let slider = crate::view::parts::Slider {
                key: "slider".into(),
                label: String::new(),
                value: 0.5,
                min: 0.0,
                max: 1.0,
                step: 0.1,
                width: 80.0,
                value_text: String::new(),
                ticks: None,
                disabled: false,
            };
            let controls = [
                well(&k, plain(), true),
                surface(plain(), s, &k, 4),
                Toggle::new(true).hide_label().build(&k),
                crate::view::checkbox::mark(&k, true),
                chosen(&k, plain()),
                slider.build(&k, |_, _| {}, |_, _| {}),
                Toggle::new(false).hide_label().build(&k),
                crate::view::checkbox::mark(&k, false),
            ];
            col().children(controls.map(|control| el().h(ROW).pt(10.0).child(control)))
        }
        let mut s = State {
            colour_theme: "indigo".into(),
            ..State::default()
        };
        s.composer.focused = true;
        let mut rt = Runtime::new(s, view, (200.0, 500.0), Env::new(true, 1.0));
        for on in [false, true] {
            rt.set_system_increased_contrast(on);
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let c = with_system(&rt.state, true).c;
            let mut lines = vec![c.border_focus; 6];
            lines.extend([c.border_base, c.text_accent]);
            for (row, line) in lines.into_iter().enumerate() {
                let line = line.premul_srgb(1.0);
                let ruled = rt.instances.iter().any(|i| {
                    (i.rect[1] / ROW) as usize == row
                        && i.rect[2] != KNOB
                        && (i.border == line || i.fill == line)
                });
                assert_eq!(ruled, on, "control {row}");
            }
        }
    }

    #[test]
    fn increased_contrast_outlines_every_surface_once_in_every_look() {
        const IDS: [u32; 5] = [1, 4, 10, 64, 199];
        fn view(s: &State, _: &mut Cx<State>) -> El {
            let k = with_system(s, false);
            col().children(
                IDS.map(|id| {
                    surface(el().size(120.0, 40.0), s, &k, id).key(format!("surface-{id}"))
                }),
            )
        }
        for mode in ["flow", "solid", "clay"] {
            let s = State {
                glass_mode: mode.into(),
                ..State::default()
            };
            s.increased_contrast.set(true);
            let line = with_system(&s, false).c.border_base;
            let mut rt = Runtime::new(s, view, (200.0, 300.0), Env::new(false, 1.0));
            rt.frame(0.0);
            for id in IDS {
                let lines: Vec<_> = rt
                    .elements()
                    .iter()
                    .filter(|e| e.path.split('/').any(|key| key == format!("surface-{id}")))
                    .filter_map(|e| e.border_color)
                    .collect();
                assert_eq!(lines, [line], "{mode} surface {id}");
            }
        }
    }

    #[test]
    fn only_flow_uses_optical_surfaces_even_after_switching_looks() {
        fn sample(s: &State, _: &mut Cx<State>) -> El {
            let k = with_system(s, false);
            let mut stack = col().w_full();
            for id in [1, 4, 8, 9, 10, 11, 12, 17, 64, 200, MESSAGE_TOOLS] {
                stack = stack
                    .child(surface(el().size(160.0, 40.0), s, &k, id).key(format!("surface-{id}")));
            }
            stack
        }
        let mut rt = Runtime::new(
            State::default(),
            sample,
            (300.0, 520.0),
            Env::new(false, 1.0),
        );
        for mode in ["flow", "solid", "clay", "flow"] {
            rt.update(|s, _| {
                s.glass_mode = mode.into();
                s.colour_theme = "coral".into();
                s.glass_tint = 0.0;
            });
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let glass = rt
                .instances
                .iter()
                .filter(|i| i.params[1] == rune::render::KIND_EFFECT)
                .count();
            if mode == "flow" {
                assert_eq!(glass, 10);
                continue;
            }
            assert_eq!(glass, 0, "{mode}");
            let paper = if mode == "clay" {
                Color::WHITE
            } else {
                sheet(&rt.state, &with_system(&rt.state, false))
            };
            let mut checked = 0;
            for e in rt.elements() {
                if e.key.as_deref().is_some_and(|k| k.starts_with("surface-")) {
                    assert_eq!(e.fill, paper, "{mode} {:?}", e.key);
                    checked += 1;
                }
            }
            assert_eq!(checked, 11);
        }
    }

    #[test]
    fn solid_popovers_do_not_draw_a_second_overlay_border() {
        fn surf_view(s: &State, _: &mut Cx<State>) -> El {
            let k = with_system(s, false);
            let id = s
                .edits
                .get("test-surf-id")
                .and_then(|e| e.text.parse::<u32>().ok())
                .unwrap_or(10);
            col().child(surface(rune::el().size(120.0, 40.0), s, &k, id).key("surf"))
        }
        let border_instances = |mode: &str, id: u32| -> usize {
            let mut s = State {
                glass_mode: mode.into(),
                ..State::default()
            };
            s.edits
                .insert("test-surf-id".into(), rune::TextEdit::new(id.to_string()));
            let mut rt = Runtime::new(s, surf_view, (200.0, 100.0), Env::new(false, 1.0));
            rt.frame(0.0);
            let rect = rt.presented("surf").unwrap().0;
            rt.instances
                .iter()
                .filter(|inst| {
                    inst.params[1] == rune::render::KIND_RECT
                        && inst.rect == rect
                        && (inst.params[0] - 1.0).abs() < 0.01
                        && inst.border[3] > 0.0
                })
                .count()
        };
        for mode in ["flow", "solid", "clay"] {
            for id in [10, 12, 16, 17] {
                assert_eq!(
                    border_instances(mode, id),
                    1,
                    "{mode} surface {id} must paint exactly one 0.5pt border (no double border)"
                );
            }
        }
    }

    #[test]
    fn button_with_custom_corner_clips_its_flow_band_and_halo_to_the_same_corner() {
        let s = State::default();
        let k = with_system(&s, false);
        let btn = Button::new("Send")
            .variant(rune_kit::ButtonVariant::Submit)
            .on_press(|_| {})
            .build_with_corner(&k, radius::XS);
        assert_eq!(btn.vis.radii(), [radius::XS; 4]);
        let clipped_band = btn
            .children
            .iter()
            .find(|c| c.vis.cold.get().and_then(|cold| cold.clip_radius).is_some())
            .expect("flow_band clip layer");
        assert_eq!(
            clipped_band
                .vis
                .cold
                .get()
                .and_then(|cold| cold.clip_radius),
            Some(radius::XS)
        );
        assert!(
            btn.children
                .iter()
                .any(|c| c.vis.radii() == [radius::XS; 4]),
            "halo and key_sunk must inherit custom corner"
        );
    }
}
