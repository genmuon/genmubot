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

/// Control fill, label ink and action fill, tuned across the full Flow glass tint range.
pub(crate) struct FlowPalette {
    pub id: &'static str,
    pub name: &'static str,
    light: [&'static str; 3],
    dark: [&'static str; 3],
}

impl FlowPalette {
    fn tones(&self, dark: bool) -> [&'static str; 3] {
        if dark { self.dark } else { self.light }
    }

    pub fn swatch(&self, dark: bool) -> Color {
        c(self.tones(dark)[0])
    }
}

pub(crate) const FLOW_PALETTES: [FlowPalette; 4] = [
    FlowPalette {
        id: "teal",
        name: "松石青",
        light: ["#07766E", "#004F4A", "#00645E"],
        dark: ["#30A094", "#BAF0E6", "#75C5B8"],
    },
    FlowPalette {
        id: "mulberry",
        name: "桑葚紫",
        light: ["#995281", "#6E305E", "#883F71"],
        dark: ["#BA7DA6", "#F9DBF0", "#DFA6CB"],
    },
    FlowPalette {
        id: "olive",
        name: "橄榄绿",
        light: ["#666D30", "#454B12", "#585E20"],
        dark: ["#8A964B", "#E2E8BA", "#B4BE79"],
    },
    FlowPalette {
        id: "ocean",
        name: "海蓝",
        light: ["#276CAE", "#104781", "#195D99"],
        dark: ["#5895D1", "#CBE9FF", "#85B6E6"],
    },
];

/// The default and the former "custom" mode both track the first glass colour.
pub(crate) fn follows_glass(s: &crate::model::State) -> bool {
    !FLOW_PALETTES.iter().any(|p| p.id == s.flow_palette)
}

/// The fixed palette also supplies the fallback when Follow theme has no tint.
pub(crate) fn button_palette(s: &crate::model::State) -> &'static FlowPalette {
    FLOW_PALETTES
        .iter()
        .find(|p| p.id == s.flow_palette)
        .unwrap_or(&FLOW_PALETTES[0])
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

/// The neutral a glass sheet starts from before the theme colour tints it.
pub fn sheet_base(dark: bool) -> Color {
    c(if dark { GRAPHITE_800 } else { STONE_50 })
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
    } else if is_solid(k) && k.is_increased_contrast() {
        // The ink's own wash takes it under 4.5:1 on a mid-tone paper; this one turns away there.
        k.c.hover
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
/// pointer leaves it as it is. In solid mode the accent is the ink itself, so a lighter neutral
/// wash and rim avoid muddy heavy blocks.
pub fn chosen(k: &Kit, e: El) -> El {
    let rim = if is_solid(k) {
        k.c.text_base.alpha(if k.dark { 0.28 } else { 0.20 })
    } else {
        k.c.bg_accent.alpha(0.4)
    };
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
    if is_solid(k) || is_clay(k) {
        return k.c.pressed;
    }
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
    if selected && !is_solid(k) && !is_clay(k) {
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

/// --gm-raised-fill, the key face a card or select stands on: neutral-25 at 90% in dark, at
/// 48.6% (the default tint) in light; white in clay; tuned tonal card step in solid mode.
pub fn face_fill(k: &Kit) -> Color {
    if is_clay(k) {
        Color::WHITE
    } else if is_solid(k) {
        solid_tone(k.c.page).card
    } else if k.is_increased_contrast() {
        // `on_face` dims a see-through key's edge with it.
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

/// The solid look (solidTheme.ts): one paper, its accent is its ink, and no clay.
pub fn is_solid(k: &Kit) -> bool {
    !is_clay(k) && k.c.bg_accent == k.c.text_base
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
            sh(2.0, 0.0, 0.0, CLAY_TEXT.alpha(0.06), false),
            sh(10.0, 28.0, 0.0, CLAY_TEXT.alpha(0.07), false),
        ];
    }
    if is_solid(k) {
        // tokens.css [data-solid]: a light black shadow and a soft white top line.
        return vec![
            sh(1.0, 2.0, 0.0, Color::BLACK.alpha(0.16), false),
            sh(0.5, 0.0, 0.0, Color::WHITE.alpha(0.14), true),
        ];
    }
    let ink = if k.dark { Color::BLACK } else { c("#241e5a") };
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

/// Input.css with every state: focus is --gm-focus-ring around the well; a wrong value keeps the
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
    if state.disabled {
        return field.fill(well_fill(k));
    }
    let danger = danger(k);
    let field = if state.invalid {
        // A well is translucent. Mix the error tint over the opaque sheet
        // so that premultiplied channels do not turn a light field charcoal.
        field.fill(mix_srgb(sheet_base(k.dark), k.c.danger.bg, 0.36))
    } else {
        field.fill(well_fill(k))
    }
    .box_shadow(well_shade(k));
    let (ring, halo) = if state.invalid {
        (danger, danger.alpha(0.12))
    } else {
        let ring = accent_line(k, k.c.bg_accent);
        (ring, ring.alpha(0.14))
    };
    if state.focused {
        field
            .outline(1.5, 0.0, ring)
            .child(halo_layer(8.0).outline(3.5, 1.5, halo))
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
        let ink = c("#241e5a");
        vec![
            sh(0.0, -1.0, 0.0, 0.0, ink.alpha(0.08), true),
            sh(0.0, 1.0, 1.0, 0.0, ink.alpha(0.08), false),
            sh(0.0, 3.0, 6.0, -2.0, ink.alpha(0.18), false),
        ]
    };
    layers.extend(contrast_edge(k, k.c.border_base));
    layers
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
    if is_solid(k) {
        return solid_tone(k.c.page).sheet;
    }
    sheet_base(k.dark)
}

/// --gm-well-fill and --gm-well, the sunken track a field or slider sits in.
pub fn well_fill(k: &Kit) -> Color {
    if is_clay(k) {
        return c("#f3f1ee");
    }
    base_ink(k.dark).alpha(0.05)
}

pub fn well_shade(k: &Kit) -> rune::Shadow {
    let color = if k.dark {
        Color::BLACK.alpha(0.35)
    } else {
        c("#241e5a").alpha(0.1)
    };
    contrast_edge(k, k.c.border_base).unwrap_or(rune::Shadow {
        y: 0.5,
        blur: 1.5,
        color,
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
        let accent = k.c.bg_accent;
        let track = if self.on {
            let track = el().fill(accent).box_shadow(rune::Shadow {
                y: 1.0,
                blur: 2.0,
                color: mix_oklab(accent, Color::BLACK, 0.4),
                inset: true,
                ..Default::default()
            });
            accent_edge(k, track)
        } else {
            let ink = if k.dark { Color::BLACK } else { c("#241e5a") };
            let fill = if k.dark {
                Color::BLACK.alpha(0.3)
            } else if is_solid(k) {
                // A solid paper's white card would swallow 7%.
                k.c.text_base.alpha(0.16)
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
        // Switch.css: the knob slides 14pt on --ui-motion-control; the track's colour changes on
        // --ui-motion-fast.
        let knob = raise(k, el())
            .key("thumb")
            .animated_changes()
            .transition(rune::Transition::none())
            .size(18.0, 18.0)
            .absolute(2.0, 2.0)
            .offset(if self.on { 14.0 } else { 0.0 }, 0.0)
            .offset_motion(crate::view::motion::CONTROL_SPRING)
            .radius(crate::theme::radius::PILL)
            // Liquid Glass UI: the knob settles white on either side.
            .fill(Color::WHITE)
            .motion(crate::view::parts::fast());
        // A solid theme can use white for the active track. Keep the thumb
        // white and outline it only when its edge would otherwise disappear.
        let knob = if self.on && contrast(accent, Color::WHITE) < 3. {
            knob.border(1., accent.mix(Color::BLACK, 0.8))
        } else {
            knob
        };
        let control = track
            .key("control")
            .size(36.0, 22.0)
            .radius(crate::theme::radius::PILL)
            .opacity(if self.disabled { 0.45 } else { 1.0 })
            .motion(crate::view::parts::fast())
            .child(knob)
            .a11y_hidden();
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
    /// Submitting: a Spinner before the label, `aria-busy`, not dimmed, and no second press.
    pub fn loading(mut self, on: bool) -> Self {
        self.loading = on;
        self
    }
    pub fn variant(mut self, v: rune_kit::ButtonVariant) -> Self {
        self.variant = v;
        self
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
        .py(4.0)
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
            _ if is_solid(k) => (
                ink.alpha(if k.dark { 0.16 } else { 0.11 }),
                ink.alpha(if k.dark { 0.23 } else { 0.17 }),
                k.c.text_base,
            ),
            _ => (
                k.c.bg_accent.alpha(0.14),
                k.c.bg_accent.alpha(0.24),
                k.c.text_accent,
            ),
        };
        let (h, px, size) = match self.size {
            // Liquid Glass UI's rows: 32 compact, 40 standard; nothing in between.
            Z::Mini | Z::Small => (32.0, 12.0, 12.0),
            Z::Regular => (32.0, 12.0, 13.0),
            Z::Large | Z::ExtraLarge => (40.0, 14.0, 13.0),
            _ => (32.0, 12.0, 13.0),
        };
        let style = font(k, size, 600.0);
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
            .gap(if h < 30.0 { 4.0 } else { 6.0 })
            .center()
            .fill(fill)
            .focus_halo(k, corner);
        if !self.disabled
            && let Some(highlight) = highlight
        {
            e = e.child(flow_band(h, highlight));
        }
        if clay && !self.disabled && matches!(self.variant, V::Submit | V::Contrast) {
            // clay.css: the primary key stands on a 3pt base in the deep ink.
            e = e.shadow(3.0, 0.0, mix_oklab(primary, Color::BLACK, 0.3));
        }
        if self.loading {
            e = e.child(
                rune_kit::Spinner::new()
                    .size(if h < 30.0 { 12.0 } else { 16.0 })
                    .color(color)
                    .build(k)
                    .a11y_hidden(),
            );
        }
        e = e.child(label);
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

/// Use a dedicated action colour as-is. A single custom accent keeps its 20% shade,
/// except in Clay where the unshaded ink is part of the preset.
pub fn primary_fill(k: &Kit) -> Color {
    let base = k.c.bg_icon_button_contrast;
    if base != k.c.bg_accent || is_clay(k) {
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
    let tint = if is_solid(k) || is_clay(k) {
        mix_oklab(k.c.bg_accent, Color::WHITE, 0.2)
    } else if k.c.submit_fg == Color::WHITE {
        k.c.submit_highlight
    } else {
        Color::WHITE
    };
    tint.alpha(0.1)
}

/// A faint band drifts across a primary key, one tile a loop (9s).
pub(crate) fn flow_band(h: f32, highlight: Color) -> El {
    use crate::view::motion::{BAND_TILE, band};
    let clear = highlight.alpha(0.0);
    let tile = |_| {
        rune::el().w(BAND_TILE).h(h).linear_gradient(
            std::f32::consts::FRAC_PI_2,
            [(0.25, clear), (0.5, highlight), (0.75, clear)],
        )
    };
    rune::el()
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .clip_rounded(h / 2.0)
        .child(
            rune::row()
                .absolute(0.0, 0.0)
                .h(h)
                .children((0..4).map(tile))
                .live_offset(&band()),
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
            c("#241e5a").alpha(0.09)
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

/// --gm-separator: the ink at 10%.
pub fn separator(k: &Kit) -> Color {
    if k.is_increased_contrast() {
        return k.c.border_base;
    }
    if is_solid(k) {
        // Mid-tone solid papers swallow 10%; 16%–18% reads cleanly on both sheet and card
        // without drawing harsh black gridlines.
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

/// --gm-raised-fill: dark paper is graphite-800 at 90%; light is the surface; solid mode uses
/// its theme-harmonized bubble surface so dark navy/forest papers never render grey bubbles.
pub fn raised_fill(k: &Kit) -> Color {
    if is_solid(k) {
        return solid_tone(k.c.page).bubble;
    }
    if k.dark {
        c(GRAPHITE_800).alpha(0.9)
    } else {
        k.c.bg_base.alpha(0.94)
    }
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

/// Follow the first glass swatch, including custom hex values. The second swatch
/// contributes to the moving light only.
fn follow_glass(k: &mut Kit, colour: Color, background: Color) {
    let foreground = contrasting_ink(colour);
    let ink = if k.dark { Color::WHITE } else { Color::BLACK };
    let amount = selection_alpha(k.dark, colour);
    let selected = if k.dark {
        background.mix(colour, amount)
    } else {
        mix_srgb(background, colour, amount)
    };
    let label = mix_for_contrast(colour, ink, 0.0, 4.55, background, selected);
    accent(k, colour, label, foreground);
    if contrast(colour, background) < 3.0 {
        k.c.border_focus = label;
        k.c.border_active = label;
    }
    k.c.submit_highlight = mix_oklab(colour, Color::WHITE, 0.28).alpha(k.c.submit_highlight.a);
    k.c.hover = colour.alpha(0.09);
    k.c.pressed = colour.alpha(0.15);
}

/// `wash` laid over an opaque `ground`.
fn over(ground: Color, wash: Color) -> Color {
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
/// Known limit: on a mid-tone paper the ink itself does not reach that, so the words keep the
/// step they have on the bare paper.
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
    let mut washes = vec![hover_fill(k), well_fill(k)];
    if is_solid(k) || is_clay(k) {
        washes.push(chosen_fill(k));
    }
    k.c.text_muted = text(k.c.text_muted, ink, &washes);
    k.c.text_faint = k.c.text_muted;
    k.c.icon_muted = k.c.text_muted;
    k.c.icon_faint = k.c.text_muted;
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
/// Known limit: a paper has one ink, and the ink's own wash (a ghost key, a well) moves towards it.
/// On a mid-tone paper text there reaches 3.4:1 and a line 2.7:1, or more.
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
    k.c.icon_muted = k.c.text_muted;
    k.c.icon_faint = k.c.text_muted;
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

fn contrasting_ink(surface: Color) -> Color {
    if contrast(Color::BLACK, surface) > contrast(Color::WHITE, surface) {
        Color::BLACK
    } else {
        Color::WHITE
    }
}

fn contrast(first: Color, second: Color) -> f32 {
    let a = first.luminance();
    let b = second.luminance();
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

pub fn kit(dark: bool) -> Kit {
    kit_with_palette(dark, &FLOW_PALETTES[0])
}

fn kit_with_palette(dark: bool, palette: &FlowPalette) -> Kit {
    let mut k = Kit::neutral(dark);
    // Two text steps under the ink: secondary and muted (faint is muted).
    let (canvas, surface, ink, secondary, muted) = if dark {
        (
            GRAPHITE_900,
            GRAPHITE_800,
            PAPER_50,
            GRAPHITE_300,
            GRAPHITE_400,
        )
    } else {
        (PAPER_50, STONE_50, GRAPHITE_900, GRAPHITE_700, GRAPHITE_600)
    };
    let faint = muted;
    k.c.page = c(canvas);
    k.c.bg_base = c(surface);
    k.c.bg_deep = c(canvas);
    k.c.layer_01 = c(surface).alpha(0.82);
    k.c.layer_02 = if dark { c(PAPER_900) } else { c(STONE_100) };
    k.c.layer_03 = if dark { c(GRAPHITE_800) } else { c(STONE_200) };
    k.c.text_base = c(ink);
    k.c.text_strong = c(ink);
    k.c.std_text = c(ink);
    k.c.text_muted = c(muted);
    k.c.text_weak = c(secondary);
    k.c.text_faint = c(faint);
    k.c.icon_base = k.c.text_base;
    k.c.icon_muted = k.c.text_muted;
    k.c.icon_faint = k.c.text_faint;
    let [control, label, button] = palette.tones(dark);
    let on_control = if dark { c(GRAPHITE_900) } else { Color::WHITE };
    accent(&mut k, c(control), c(label), on_control);
    k.c.bg_icon_button_contrast = c(button);
    if !dark {
        k.c.submit_highlight = c(palette.dark[2]).alpha(k.c.submit_highlight.a);
    }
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
    k.c.border_base = c(ink).alpha(if dark { 0.13 } else { 0.09 });
    k.c.border_muted = k.c.border_base;
    k.c.border_weak = k.c.border_base;
    k.c.hover = k.c.bg_accent.alpha(if dark { 0.17 } else { 0.07 });
    k.c.pressed = k.c.bg_accent.alpha(0.14);
    k.ty.ui = TextStyle::new(14.0, 400.0).lh(21.0);
    k.ty.ui_compact = TextStyle::new(13.0, 400.0).lh(18.0);
    k
}

/// The same material choices and colour families as web/preferences.ts and solidTheme.ts.
#[doc(hidden)]
pub fn for_state(s: &crate::model::State) -> Kit {
    with_system(s, s.dark)
}

/// Tuned secondary-surface and ink ramp for solid mode. Each of the 7 curated solid presets gets
/// a hand-balanced monochrome/tinted ladder (preventing stark white cards on muddy taupe sheets
/// and preventing sRGB white-mixing from washing out navy or forest green); custom picker colors
/// derive an OKLab chroma-preserving ladder with guaranteed card/sheet separation.
struct SolidTone {
    sheet: Color,
    card: Color,
    bubble: Color,
    layer_02: Color,
    layer_03: Color,
    layer_04: Color,
    ink: Color,
    text_weak: Color,
    text_muted: Color,
}

fn oklab_step(base: Color, delta_l: f32, chroma_keep: f32) -> Color {
    let [l, a, b, alpha] = base.to_oklab();
    Color::from_oklab([
        (l + delta_l).clamp(0.0, 1.0),
        a * chroma_keep,
        b * chroma_keep,
        alpha,
    ])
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

fn solid_tone(page: Color) -> SolidTone {
    #[allow(clippy::too_many_arguments)]
    let preset = |sheet, card, bubble, l2, l3, l4, ink, weak, muted| SolidTone {
        sheet: c(sheet),
        card: c(card),
        bubble: c(bubble),
        layer_02: c(l2),
        layer_03: c(l3),
        layer_04: c(l4),
        ink: c(ink),
        text_weak: c(weak),
        text_muted: c(muted),
    };
    if page == c("#ffffff") {
        return preset(
            "#ececee", "#ffffff", "#f2f2f5", "#f1f1f3", "#e4e4e7", "#d4d4d8", "#1c1c1e", "#525258",
            "#6c6c73",
        );
    }
    if page == c(PAPER_50) {
        return preset(
            "#e6e2d9",
            "#faf8f4",
            "#faf8f4",
            "#eae6de",
            "#ddd8cd",
            "#cdc7ba",
            GRAPHITE_900,
            "#4f4c45",
            "#69655c",
        );
    }
    if page == c(STONE_200) {
        return preset(
            "#cfc9be",
            "#ece9e1",
            "#ece9e1",
            "#d3cec3",
            "#c4beb2",
            "#b4ada0",
            GRAPHITE_900,
            "#47443d",
            "#5e5a51",
        );
    }
    if page == c(GRAPHITE_900) {
        return preset(
            "#282724", "#353430", "#2d2c29", "#2c2b28", "#3b3a35", "#4a4943", PAPER_50, "#c7c4bc",
            "#9c9990",
        );
    }
    if page == c("#000000") {
        return preset(
            "#121214", "#222226", "#19191d", "#17171a", "#28282d", "#37373e", "#f5f5f7", "#c5c5cd",
            "#9696a0",
        );
    }
    if page == c("#10175f") {
        return preset(
            "#172070", "#24308c", "#1b257c", "#1b257c", "#2c3a9a", "#3a4aad", "#f3f5ff", "#c5cdf2",
            "#99a5db",
        );
    }
    if page == c(SAGE_900) {
        return preset(
            "#22341e", "#30472b", "#263a22", "#263a22", "#375131", "#46653f", "#f1f6f0", "#c1d4bd",
            "#94af8f",
        );
    }

    // A mid-tone paper may need black ink even if it looks dark next to white.
    let ink = if contrast(c(GRAPHITE_900), page) >= 4.65 {
        c(GRAPHITE_900)
    } else {
        contrasting_ink(page)
    };
    if ink == Color::WHITE {
        let [l, ..] = page.to_oklab();
        // Mid-tone dark picker colours (e.g. #7a6a9a, #808080-#8c8c8c) lose white-ink contrast if
        // lifted higher; ground the sheet and card deeper so both keep >= 4.5:1 contrast against
        // white ink while preserving card-over-sheet separation.
        let (mut sheet_dl, mut card_dl) = if l >= 0.45 {
            (-0.075, -0.01)
        } else if l >= 0.32 {
            (0.055, 0.115)
        } else {
            (0.075, 0.145)
        };
        let mut sheet = oklab_step(page, sheet_dl, 0.90);
        let mut card = oklab_step(page, card_dl, 0.86);
        while contrast(ink, card) < 4.6 && card_dl > -0.30 {
            card_dl -= 0.015;
            sheet_dl -= 0.015;
            card = oklab_step(page, card_dl, 0.86);
            sheet = oklab_step(page, sheet_dl, 0.90);
        }
        if contrast(card, sheet) < 1.18 {
            let lifted = oklab_step(page, card_dl + 0.04, 0.82);
            if contrast(ink, lifted) >= 4.6 {
                card = lifted;
            } else {
                sheet = oklab_step(page, sheet_dl - 0.04, 0.90);
            }
        }
        let bubble = if l >= 0.45 {
            sheet
        } else {
            oklab_step(page, sheet_dl + 0.025, 0.88)
        };
        SolidTone {
            sheet,
            card,
            bubble,
            layer_02: oklab_step(page, sheet_dl + 0.02, 0.90),
            layer_03: oklab_step(page, card_dl + 0.03, 0.85),
            layer_04: oklab_step(page, card_dl + 0.09, 0.80),
            ink,
            text_weak: mix_for_contrast(sheet, ink, 0.82, 4.05, card, sheet),
            text_muted: mix_for_contrast(sheet, ink, 0.66, 3.05, card, sheet),
        }
    } else {
        let [l, ..] = page.to_oklab();
        let mut sheet_dl = if l > 0.94 { -0.06 } else { -0.045 };
        let mut sheet = oklab_step(page, sheet_dl, 0.92);
        // Bound sheet darkening near the crossover between black and white ink.
        while contrast(ink, sheet) < 4.6 && sheet_dl < 0.0 {
            sheet_dl = (sheet_dl + 0.01).min(0.0);
            sheet = oklab_step(page, sheet_dl, 0.92);
        }
        let mut card = if l > 0.94 {
            Color::WHITE
        } else {
            oklab_step(page, 0.085, 0.82)
        };
        if contrast(card, sheet) < 1.18 {
            card = oklab_step(page, 0.105, 0.78);
            if contrast(card, sheet) < 1.18 {
                sheet = oklab_step(page, sheet_dl - 0.03, 0.92);
            }
        }
        if contrast(ink, sheet) < 4.55 {
            sheet = page;
        }
        let bubble = if contrast(card, page) >= 1.15 {
            card
        } else {
            sheet
        };
        SolidTone {
            sheet,
            card,
            bubble,
            layer_02: oklab_step(page, sheet_dl + 0.005, 0.92),
            layer_03: oklab_step(page, -0.09, 0.90),
            layer_04: oklab_step(page, -0.15, 0.88),
            ink,
            text_weak: mix_for_contrast(sheet, ink, 0.76, 4.05, card, sheet),
            text_muted: mix_for_contrast(sheet, ink, 0.60, 3.05, card, sheet),
        }
    }
}

/// Complete snapshot of appearance settings shared across `theme` memoization and overlays.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ThemeFingerprint {
    theme_mode: String,
    glass_mode: String,
    flow_palette: String,
    glass_clay: String,
    glass_solid: String,
    glass_tint_bits: u32,
    glass_colors: Vec<String>,
    font_size_bits: u32,
    ui_size_bits: u32,
}

impl ThemeFingerprint {
    pub(crate) fn of(s: &crate::model::State) -> Self {
        Self {
            theme_mode: s.theme_mode.clone(),
            glass_mode: s.glass_mode.clone(),
            flow_palette: s.flow_palette.clone(),
            glass_clay: s.glass_clay.clone(),
            glass_solid: s.glass_solid.clone(),
            glass_tint_bits: s.glass_tint.to_bits(),
            glass_colors: s.glass_colors.clone(),
            font_size_bits: s.font_size.to_bits(),
            ui_size_bits: s.ui_size.to_bits(),
        }
    }

    pub(crate) fn apply(self, s: &mut crate::model::State) {
        s.theme_mode = self.theme_mode;
        s.glass_mode = self.glass_mode;
        s.flow_palette = self.flow_palette;
        s.glass_clay = self.glass_clay;
        s.glass_solid = self.glass_solid;
        s.glass_tint = f32::from_bits(self.glass_tint_bits);
        s.glass_colors = self.glass_colors;
        s.font_size = f32::from_bits(self.font_size_bits);
        s.ui_size = f32::from_bits(self.ui_size_bits);
    }

    #[inline]
    fn matches_kit(&self, s: &crate::model::State) -> bool {
        self.font_size_bits == s.font_size.to_bits()
            && self.ui_size_bits == s.ui_size.to_bits()
            && self.glass_mode == s.glass_mode
            && self.glass_clay == s.glass_clay
            && self.glass_solid == s.glass_solid
            && self.flow_palette == s.flow_palette
            && self.glass_colors.first() == s.glass_colors.first()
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
    let mut k;
    // clay.css rides on the solid theme: its ground is the paper, then its own ink and keys.
    let clay = (s.glass_mode == "clay").then_some(match s.glass_clay.as_str() {
        "sakura" => ("#f7eef0", "#fcf0f2", "#f7dae0", "#edc0ca", "#9c3f55"),
        "mint" => ("#edf4f0", "#edf7f2", "#d4eee1", "#b5dfc9", "#2c6e52"),
        "milk" => ("#f2f0ec", "#f3f2f0", "#e6e4e0", "#d3d0ca", "#57534d"),
        // Not in the web palette: the mean lightness and chroma of sky, sakura and mint at hue 300.
        "wisteria" => ("#f2f0f7", "#f5f2fb", "#e8e1f7", "#d6cbee", "#6b5393"),
        _ => ("#edf2f7", "#eef5fc", "#d9e9f8", "#bcd7ef", "#2f6797"),
    });
    if s.glass_mode == "solid" || clay.is_some() {
        let page = match clay {
            Some((ground, ..)) => c(ground),
            None => parse(&s.glass_solid).unwrap_or(Color::WHITE),
        };
        let tone = solid_tone(page);
        let ink = tone.ink;
        let dark = ink.luminance() > page.luminance();
        k = kit(dark);
        k.c.page = page;
        k.c.bg_deep = page;
        k.c.bg_base = tone.sheet;
        k.c.layer_01 = tone.sheet;
        k.c.layer_02 = tone.layer_02;
        k.c.layer_03 = tone.layer_03;
        k.c.layer_04 = tone.layer_04;
        k.c.bg_button_neutral = tone.sheet;
        k.c.text_base = ink;
        k.c.text_strong = ink;
        k.c.std_text = ink;
        let surfaces = [page, tone.sheet, tone.card];
        let backdrop = surfaces
            .into_iter()
            .min_by(|a, b| contrast(ink, *a).total_cmp(&contrast(ink, *b)))
            .unwrap();
        let secondary =
            |color, target| mix_for_contrast(color, ink, 0.0, target, backdrop, backdrop);
        k.c.text_weak = secondary(tone.text_weak, 5.0);
        k.c.text_muted = secondary(tone.text_muted, 4.56);
        k.c.text_faint = k.c.text_muted;
        k.c.icon_base = ink;
        k.c.icon_muted = k.c.text_muted;
        k.c.icon_faint = k.c.text_muted;
        k.c.border_base = ink.alpha(if dark { 0.16 } else { 0.14 });
        k.c.border_muted = k.c.border_base;
        k.c.border_weak = k.c.border_base;
        // A wash towards the ink can erase the contrast on medium papers.
        let opposite = if dark { Color::BLACK } else { Color::WHITE };
        let wash = if surfaces.into_iter().any(|bg| {
            contrast(ink, bg.mix(ink, 0.10)) < 4.55 || contrast(ink, mix_srgb(bg, ink, 0.10)) < 4.55
        }) {
            opposite
        } else {
            ink
        };
        k.c.hover = wash.alpha(0.06);
        k.c.pressed = wash.alpha(0.10);
        let on_button = mix_for_contrast(
            page,
            opposite,
            0.0,
            5.0,
            ink,
            mix_oklab(ink, Color::WHITE, 0.08),
        );
        accent(&mut k, ink, ink, on_button);
    } else {
        k = kit_with_palette(dark, button_palette(s));
    }
    if let Some((_, tint, soft, edge, ink)) = clay {
        k.c.layer_01 = c(tint);
        k.c.layer_02 = c(soft);
        k.c.layer_03 = c(edge);
        k.c.text_base = CLAY_TEXT;
        k.c.text_strong = k.c.text_base;
        k.c.std_text = k.c.text_base;
        k.c.text_weak = c("#57534e");
        k.c.text_muted = c("#6e6963");
        k.c.text_faint = k.c.text_muted;
        k.c.icon_base = k.c.text_base;
        k.c.icon_muted = k.c.text_muted;
        k.c.icon_faint = k.c.text_faint;
        accent(&mut k, c(ink), c(ink), Color::WHITE);
        k.c.hover = c(ink).alpha(0.08);
        k.c.pressed = c(ink).alpha(0.10);
    } else if s.glass_mode != "solid" {
        // Glass tints the page and ordinary ink independently of the button choice.
        let glass = s.glass_colors.first().and_then(|v| parse(v));
        let tint =
            |from: Color, amount: f32| glass.map_or(from, |colour| mix_oklab(from, colour, amount));
        let ink = tint(k.c.text_base, if k.dark { 0.10 } else { 0.24 });
        k.c.text_base = ink;
        k.c.text_strong = ink;
        k.c.std_text = ink;
        k.c.icon_base = ink;
        k.c.text_weak = tint(k.c.text_weak, 0.08);
        let muted = tint(k.c.text_muted, 0.08);
        k.c.text_muted = if let Some(colour) = glass {
            // Cards blend the neutral sheet into the tinted one. Keep labels
            // legible at both extremes, including black glass in dark mode.
            let surface = sheet(s, &k);
            let background = [surface, k.c.page, k.c.bg_base]
                .into_iter()
                .min_by(|a, b| contrast(ink, *a).total_cmp(&contrast(ink, *b)))
                .unwrap();
            if follows_glass(s) {
                follow_glass(&mut k, colour, background);
            }
            k.c.text_weak = mix_for_contrast(k.c.text_weak, ink, 0.0, 4.6, background, background);
            mix_for_contrast(muted, ink, 0.0, 4.56, background, background)
        } else if k.dark {
            mix_oklab(muted, ink, 0.15)
        } else {
            muted
        };
        k.c.text_faint = k.c.text_muted;
        k.c.icon_muted = k.c.text_muted;
        k.c.icon_faint = k.c.text_faint;
    }
    let sheet = sheet(s, &k);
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

/// clay.css --ui-ink. No other look's ink is exactly this, so it tells a kit is clay.
const CLAY_TEXT: Color = Color {
    r: 0.059511,
    g: 0.054480,
    b: 0.049707,
    a: 1.0,
};

pub fn is_clay(k: &Kit) -> bool {
    k.c.text_base == CLAY_TEXT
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
    e.backdrop_blur(8.0)
        .fill(scrim(s, k))
        .transition(crate::view::motion::backdrop_fade(s))
}

pub fn scrim(s: &crate::model::State, k: &Kit) -> Color {
    let tint = if uses_glass(s) {
        (s.glass_tint / 100.0).clamp(0.0, 1.0)
    } else {
        0.3
    };
    if k.dark {
        Color::BLACK.alpha(0.20 + 0.12 * tint)
    } else {
        base_ink(false).alpha(0.09 + 0.08 * tint)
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
/// widget tabs stand on. Flow colours tint it enough to read as the theme on any screen; 6%
/// looked white on Windows.
pub fn sheet(s: &crate::model::State, k: &Kit) -> Color {
    match s.glass_mode.as_str() {
        "solid" => return solid_tone(k.c.page).sheet,
        "clay" => return Color::WHITE,
        _ => {}
    }
    let sheet = sheet_base(k.dark);
    match s.glass_colors.first().and_then(|v| parse(v)) {
        Some(colour) => mix_srgb(sheet, colour, if k.dark { 0.12 } else { 0.16 }),
        None => sheet,
    }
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
            color: c("#0a081e").alpha(if k.dark { 0.5 } else { 0.28 }),
            ..Default::default()
        })
        .box_shadow(rune::Shadow {
            y: 1.0,
            blur: 2.0,
            color: c("#0a081e").alpha(if k.dark { 0.22 } else { 0.1 }),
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
            e.fill(Color::WHITE)
                .border(if ruled { 0.5 } else { 0.0 }, k.c.border_base)
                .shadow(10.0, 28.0, c("#45423f").alpha(0.07))
                .shadow(2.0, 0.0, c("#45423f").alpha(0.06)),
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
            color: c("#100d20").alpha(if k.dark { 0.36 } else { 0.15 }),
            ..Default::default()
        });
    }
    // A menu or hover card floats over panes of its own colour, a white widget under a white
    // menu: a hairline and a near shadow keep its edge.
    // Glass keeps its lens in its own border field and clay draws no border of its own, so they
    // need the overlay hairline; solid surfaces already draw a 0.5pt border in `solid_face`.
    if matches!(id, 9 | 10 | 12 | 16 | 17 | 128 | 129 | 132) || id >= MESSAGE_TOOLS {
        let face = face.box_shadow(rune::Shadow {
            y: 6.0,
            blur: 18.0,
            color: c("#0a081e").alpha(if k.dark { 0.45 } else { 0.16 }),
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
        10 | 12 | 16 | 17 | 129 | 131 => radius::LG,
        200 => radius::MD,
        _ => glass_radius(s),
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
                color: c("#241e5a").alpha(0.30),
                ..Default::default()
            },
            rune::Shadow {
                y: 1.0,
                color: Color::WHITE.alpha(if k.dark { 0.05 } else { 0.0 }),
                inset: true,
                ..Default::default()
            },
        ] {
            glass = glass.box_shadow(shadow);
        }
        return glass;
    }
    // Glass.css lists shadows topmost first. Rune paints them back to front.
    let depth = if k.dark {
        Color::BLACK.alpha(0.55)
    } else {
        c("#241e5a").alpha(0.16)
    };
    for (x, y, blur, spread, color, inset) in [
        (
            0.0,
            0.0,
            14.0,
            1.0,
            Color::WHITE.alpha(if k.dark { 0.03 } else { 0.30 }),
            true,
        ),
        (0.0, 24.0, 56.0, -24.0, c("#0a081e").alpha(0.50), false),
        (0.0, 1.0, 2.0, 0.0, c("#0a081e").alpha(0.22), false),
        (0.0, 0.0, 22.0, -8.0, depth, true),
        (-1.0, -1.0, 2.0, 0.0, Color::WHITE.alpha(0.025), true),
        (1.0, 1.0, 2.0, 0.0, Color::WHITE.alpha(0.05), true),
        (
            0.0,
            1.0,
            0.0,
            0.0,
            Color::WHITE.alpha(if k.dark { 0.05 } else { 0.0 }),
            true,
        ),
    ] {
        glass = glass.box_shadow(rune::Shadow {
            x,
            y,
            blur,
            spread,
            color,
            inset,
        });
    }
    glass
}

/// The colours of the page's corner light: the owner's first, their second (or the first
/// again) and the two mixed. None until the owner chooses a colour in Appearance.
pub fn flow_light(s: &crate::model::State) -> Option<[Color; 3]> {
    let colors = &s.glass_colors;
    let a = colors.first().and_then(|v| parse(v))?;
    let b = colors.get(1).and_then(|v| parse(v)).unwrap_or(a);
    Some([a, b, mix_srgb(a, b, 0.5)])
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
    if let Some([a, b, _]) = flow_light(s) {
        let (w, h) = (width * 0.60, height * 0.82);
        let strength = if k.c.page.luminance() < 0.27 {
            0.11
        } else {
            0.16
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

    /// A menu's rows, 4 in, have the menu's corner less 4 in every look, clay
    /// included, where sheets keep their 16.
    #[test]
    fn menu_rows_run_concentric_with_the_menu_in_every_look() {
        for mode in ["flow", "solid", "clay"] {
            let s = State {
                glass_mode: mode.into(),
                ..State::default()
            };
            for id in [10, 12, 16, 17] {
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
                (&[10, 12, 16, 17, 131], radius::LG),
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

    /// The page has no light of its own: no wash until the owner chooses a colour, so the
    /// violet-to-pink gradient is gone for good.
    #[test]
    fn the_page_is_plain_until_the_owner_chooses_a_colour() {
        let mut s = State::default();
        assert!(s.glass_colors.is_empty(), "a new device has chosen nothing");
        assert!(flow_light(&s).is_none());
        s.glass_colors = vec!["#2f6797".into()];
        let [a, b, mixed] = flow_light(&s).unwrap();
        assert_eq!(a, b, "one colour lights both corners");
        assert_eq!(mixed, a);
        s.glass_colors.push("#edc0ca".into());
        let [a, b, mixed] = flow_light(&s).unwrap();
        assert_ne!(a, b);
        assert_eq!(mixed, mix_srgb(a, b, 0.5));
    }

    #[test]
    fn flow_presets_keep_actions_and_selected_labels_legible_in_both_appearances() {
        for id in std::iter::once("auto").chain(FLOW_PALETTES.iter().map(|p| p.id)) {
            for mode in ["system", "light", "dark"] {
                for system_dark in [false, true] {
                    let s = State {
                        theme_mode: mode.into(),
                        flow_palette: id.into(),
                        ..State::default()
                    };
                    let k = with_system(&s, system_dark);
                    assert_eq!(k.dark, mode == "dark" || (mode == "system" && system_dark));
                    let c = &k.c;
                    let button = primary_fill(&k);
                    let check = |name: &str, fg, bg, floor| {
                        let ratio = contrast(fg, bg);
                        assert!(ratio >= floor, "{id}: {name} (dark={}): {ratio}", k.dark);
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
                    for bg in [c.page, sheet(&s, &k)] {
                        check("body", c.text_base, bg, 4.5);
                        check("secondary", row_caption(&k, false), bg, 4.5);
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
    fn solid_surface_and_accent_use_the_chosen_paper_and_ink() {
        let s = State {
            glass_mode: "solid".into(),
            glass_solid: "#101010".into(),
            ..State::default()
        };
        let k = for_state(&s);
        let colors = k.c;
        assert!(is_solid(&k));
        assert!(colors.bg_base.luminance() > colors.page.luminance());
        assert_eq!(colors.bg_accent, colors.text_base);
        assert_eq!(colors.border_focus, colors.text_base);
        assert_eq!(colors.submit_fg, colors.page);
    }

    #[test]
    fn paper_and_clay_keys_keep_their_ink_during_selection_and_hover() {
        for (mode, colours) in [
            (
                "solid",
                &[
                    "#ffffff", "#f3f1ec", "#dad6cd", "#1f1e1c", "#000000", "#10175f", "#1a2817",
                    "#808080", "#777777", "#757575", "#ff0000", "#87960f", "#00a51e", "#3d3652",
                ][..],
            ),
            ("clay", &["sky", "sakura", "mint", "milk", "wisteria"][..]),
        ] {
            for &colour in colours {
                let s = State {
                    glass_mode: mode.into(),
                    glass_solid: if mode == "solid" {
                        colour.into()
                    } else {
                        "#000000".into()
                    },
                    glass_clay: if mode == "clay" {
                        colour.into()
                    } else {
                        "sky".into()
                    },
                    ..State::default()
                };
                let k = with_system(&s, false);
                let check = |fg, bg| {
                    assert!(
                        contrast(fg, bg) >= 4.5,
                        "{colour} {} on {}",
                        fg.hex(),
                        bg.hex()
                    )
                };
                let other = with_system(&s, true);
                assert_eq!(k.c.page, other.c.page);
                assert_eq!(k.c.bg_accent, other.c.bg_accent);
                for bg in [k.c.page, sheet(&s, &k), face_fill(&k)] {
                    check(k.c.text_muted, bg);
                    check(k.c.text_weak, bg);
                    let fill = chosen_fill(&k);
                    for selected in [
                        bg.mix(fill.alpha(1.0), fill.a),
                        mix_srgb(bg, fill.alpha(1.0), fill.a),
                    ] {
                        check(k.c.text_base, selected);
                        check(k.c.text_accent, selected);
                    }
                }
                let primary = primary_fill(&k);
                let shine = action_highlight(&k);
                check(k.c.submit_fg, k.c.bg_accent);
                for bg in [primary, mix_oklab(primary, Color::WHITE, 0.08)] {
                    check(k.c.submit_fg, bg);
                    check(k.c.submit_fg, bg.mix(shine.alpha(1.0), shine.a));
                    check(k.c.submit_fg, mix_srgb(bg, shine.alpha(1.0), shine.a));
                }
            }
        }
    }

    #[test]
    fn cards_and_lines_stand_out_on_any_solid_paper() {
        for paper in [
            // All 7 curated SOLID_PALETTE presets
            "#ffffff", "#f3f1ec", "#dad6cd", "#1f1e1c", "#000000", "#10175f", "#1a2817",
            // Representative custom picker papers (mid-tone, dark, pastel, vivid, near 0.27 cutoff)
            "#3d3652", "#7a6a9a", "#e8e0f0", "#101010", "#2f6797", "#808080", "#8c8c8c", "#8e8e8e",
            "#959595", "#a0a0a0", "#b08840",
        ] {
            let s = State {
                glass_mode: "solid".into(),
                glass_solid: paper.into(),
                ..State::default()
            };
            let k = for_state(&s);
            assert!(is_solid(&k), "{paper}: must stay recognized as solid");
            let (sheet, card) = (sheet(&s, &k), face_fill(&k));
            let line = separator(&k);
            let on_card = mix_srgb(card, line.alpha(1.0), line.a);
            assert!(
                contrast(card, sheet) >= 1.15,
                "{paper}: card vs sheet contrast {}",
                contrast(card, sheet)
            );
            assert!(
                contrast(on_card, card) >= 1.25,
                "{paper}: separator on card contrast {}",
                contrast(on_card, card)
            );
            let curated = matches!(
                paper,
                "#ffffff" | "#f3f1ec" | "#dad6cd" | "#1f1e1c" | "#000000" | "#10175f" | "#1a2817"
            );
            let min_primary = if curated { 7.0 } else { 4.5 };
            let min_weak = if curated { 4.5 } else { 4.0 };
            let min_muted = if curated { 3.5 } else { 3.0 };
            assert!(
                contrast(k.c.text_base, card) >= min_primary
                    && contrast(k.c.text_base, sheet) >= min_primary,
                "{paper}: primary ink contrast card={} sheet={}",
                contrast(k.c.text_base, card),
                contrast(k.c.text_base, sheet)
            );
            assert!(
                contrast(k.c.text_weak, card) >= min_weak
                    && contrast(k.c.text_weak, sheet) >= min_weak,
                "{paper}: secondary ink contrast card={} sheet={}",
                contrast(k.c.text_weak, card),
                contrast(k.c.text_weak, sheet)
            );
            assert!(
                contrast(k.c.text_muted, card) >= min_muted
                    && contrast(k.c.text_muted, sheet) >= min_muted,
                "{paper}: muted ink contrast card={} sheet={}",
                contrast(k.c.text_muted, card),
                contrast(k.c.text_muted, sheet)
            );
            // Chosen highlight stays restrained (no heavy dark-grey stain on light papers).
            assert!(
                chosen_fill(&k).a <= 0.16,
                "{paper}: chosen_fill too heavy: {}",
                chosen_fill(&k).a
            );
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
                    glass_colors: vec!["#c7b1ff".into()],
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
            let panel = sheet_base(dark);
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
    fn following_the_theme_keeps_controls_legible_on_light_and_dark_glass() {
        for dark in [false, true] {
            for value in [
                INDIGO_600,
                SKY_500,
                SAGE_500,
                AMBER_400,
                CORAL_500,
                CRIMSON_600,
                "#6b6f76",
                "#fff2b0",
                "#f0ff96",
                "#747474",
                "#777777",
                "#000000",
                "#ffffff",
            ] {
                let s = State {
                    flow_palette: "theme".into(),
                    glass_colors: vec![value.into(), "#6789ab".into()],
                    ..State::default()
                };
                let k = with_system(&s, dark);
                let c = &k.c;
                let check = |name, fg, bg, floor| {
                    let ratio = contrast(fg, bg);
                    assert!(ratio >= floor, "{value} dark={dark} {name} {ratio}");
                };
                assert_eq!(c.bg_accent, parse(value).unwrap());
                check("control", c.submit_fg, c.bg_accent, 4.5);
                let glow = action_highlight(&k);
                let button = primary_fill(&k);
                let hovered = mix_oklab(button, Color::WHITE, 0.08);
                for fill in [button, hovered, hovered.mix(glow.alpha(1.0), glow.a)] {
                    check("button", c.submit_fg, fill, 4.5);
                }
                let amount = chosen_fill(&k).a;
                let panel = sheet(&s, &k);
                let card = face_fill(&k);
                for bg in [
                    c.page,
                    panel,
                    panel.mix(card.alpha(1.0), card.a),
                    mix_srgb(panel, card.alpha(1.0), card.a),
                ] {
                    check("muted", c.text_muted, bg, 4.5);
                    check("secondary", c.text_weak, bg, 4.5);
                    check("focus", c.border_focus, bg, 3.0);
                    check("label", c.text_accent, bg, 4.5);
                    for selected in [
                        bg.mix(c.bg_accent, amount),
                        mix_srgb(bg, c.bg_accent, amount),
                    ] {
                        check("row", c.text_base, selected, 4.5);
                        check("selection", c.text_accent, selected, 4.5);
                    }
                }
            }
        }
    }

    #[test]
    fn small_words_stay_legible_in_wells_and_on_hovered_and_danger_washes() {
        let flow = ["", INDIGO_600, AMBER_400, CRIMSON_600, "#f0ff96", "#000000"];
        let solid = ["#ffffff", "#f3f1ec", "#1f1e1c", "#000000", "#10175f"];
        let clay = ["sky", "sakura", "mint", "milk", "wisteria"];
        for (mode, colours) in [("flow", &flow[..]), ("solid", &solid), ("clay", &clay)] {
            for &colour in colours {
                for dark in [false, true] {
                    let mut s = State {
                        glass_mode: mode.into(),
                        ..State::default()
                    };
                    match mode {
                        "solid" => s.glass_solid = colour.into(),
                        "clay" => s.glass_clay = colour.into(),
                        _ if colour.is_empty() => {}
                        _ => s.glass_colors = vec![colour.into()],
                    }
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
                            assert!(ratio >= 4.5, "{mode} {colour} dark={dark} {name} {ratio}");
                        };
                        for wash in [Color::TRANSPARENT, well_fill(&k), hover_fill(&k)] {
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
                        assert!(
                            ratio >= 4.5,
                            "{mode} {colour} dark={dark} hovered danger key {ratio}"
                        );
                    }
                    assert_ne!(c.text_muted, c.text_base, "muted stays a step of its own");
                    assert!(
                        contrast(c.text_weak, panel) > contrast(c.text_muted, panel),
                        "{mode} {colour} dark={dark}: secondary reads above muted"
                    );
                    let red = danger(&k);
                    assert!(red.r > 1.2 * red.g, "danger stays red");
                }
            }
        }
    }

    #[test]
    fn increased_contrast_keeps_text_at_4_5_and_lines_at_3_on_every_surface_and_hovered_row() {
        let flow = [
            "",
            INDIGO_600,
            SKY_500,
            SAGE_500,
            AMBER_400,
            CORAL_500,
            CRIMSON_600,
            "#f0ff96",
            "#777777",
            "#000000",
            "#ffffff",
        ];
        let solid = [
            "#ffffff", "#f3f1ec", "#dad6cd", "#1f1e1c", "#000000", "#10175f", "#1a2817", "#3d3652",
            "#757575", "#808080", "#ff0000",
        ];
        let clay = ["sky", "sakura", "mint", "milk", "wisteria"];
        for (mode, colours) in [("flow", &flow[..]), ("solid", &solid), ("clay", &clay)] {
            for &colour in colours {
                for dark in [false, true] {
                    let mut s = State {
                        glass_mode: mode.into(),
                        ..State::default()
                    };
                    match mode {
                        "solid" => s.glass_solid = colour.into(),
                        "clay" => s.glass_clay = colour.into(),
                        _ if colour.is_empty() => {}
                        _ => s.glass_colors = vec![colour.into()],
                    }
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
                            assert!(ratio >= floor, "{mode} {colour} dark={dark} {name} {ratio}");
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
            glass_colors: vec![INDIGO_600.into()],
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
    fn flow_glass_and_button_tones_are_independent_in_both_appearances() {
        for dark in [false, true] {
            let plain = State::default();
            let plain_kit = with_system(&plain, dark);
            for colours in [
                vec![],
                vec!["#fff2b0".to_owned()],
                vec![INDIGO_600.to_owned(), "#e2664b".to_owned()],
                vec!["#4c93c9".to_owned(), "#c23b3b".to_owned()],
                vec!["#ffffff".to_owned()],
                vec!["#000000".to_owned()],
            ] {
                let mut s = State {
                    glass_colors: colours,
                    ..State::default()
                };
                let original = with_system(&s, dark);
                let light = flow_light(&s);
                let surface = sheet(&s, &original);
                assert_eq!(light.is_none(), s.glass_colors.is_empty());
                if !s.glass_colors.is_empty() {
                    assert_ne!(surface, sheet(&plain, &plain_kit));
                    assert_ne!(original.c.text_base, plain_kit.c.text_base);
                }
                for p in FLOW_PALETTES {
                    s.flow_palette = p.id.into();
                    let k = with_system(&s, dark);
                    assert_eq!(k.c.bg_accent, p.swatch(dark));
                    assert_eq!(primary_fill(&k), c(p.tones(dark)[2]));
                    assert_eq!(k.c.submit_fg, plain_kit.c.submit_fg);
                    assert_eq!(flow_light(&s), light);
                    assert_eq!(sheet(&s, &k), surface);
                    assert_eq!(k.c.page, original.c.page);
                    assert_eq!(k.c.text_base, original.c.text_base);
                    assert_eq!(k.c.text_muted, original.c.text_muted);
                    assert_eq!(k.c.icon_base, original.c.icon_base);
                    assert!(contrast(k.c.text_muted, surface) >= 4.5);
                    assert!(contrast(k.c.border_focus, surface) >= 3.0);
                    assert_eq!(k.c.border_focus, k.c.border_active);
                    for selected in [
                        surface.mix(k.c.bg_accent, chosen_fill(&k).a),
                        mix_srgb(surface, k.c.bg_accent, chosen_fill(&k).a),
                    ] {
                        assert!(contrast(k.c.text_base, selected) >= 4.5);
                        assert!(contrast(k.c.text_accent, selected) >= 4.5);
                        assert!(contrast(row_caption(&k, true), selected) >= 4.5);
                    }
                }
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
                s.glass_solid = "#111111".into();
                s.glass_colors = vec!["#ff0055".into()];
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
}
