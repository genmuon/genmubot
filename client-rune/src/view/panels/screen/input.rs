//! Keyboard, modifier, mouse, scroll, and coordinate-mapping helpers for the remote screen.
use serde_json::{Value, json};
use std::time::Duration;

/// A press held this long becomes a right click.
pub(super) const LONG: Duration = Duration::from_millis(500);
/// Points of wheel travel per discrete line step.
pub(super) const LINE: f32 = 10.0;
/// Minimum interval between coalesced pointer move packets (~60 Hz).
pub(super) const MOVE_INTERVAL: Duration = Duration::from_millis(16);
/// Virtual trackpad sensitivity multiplier on touch screens.
pub(super) const TRACKPAD_GAIN: f32 = 1.35;

/// Sticky modifiers toggled from the mobile shortcut bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct StickyMods {
    pub(super) ctrl: bool,
    pub(super) cmd: bool,
    pub(super) alt: bool,
    pub(super) shift: bool,
}

impl StickyMods {
    pub(super) fn merge(self, mods: rune::Mods) -> rune::Mods {
        rune::Mods {
            ctrl: mods.ctrl || self.ctrl,
            cmd: mods.cmd || self.cmd,
            alt: mods.alt || self.alt,
            shift: mods.shift || self.shift,
            ..mods
        }
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }
}

pub(super) fn lines(points: f32) -> i32 {
    (points / LINE).clamp(-100.0, 100.0) as i32
}

#[cfg(test)]
pub(super) fn at(x: f32, y: f32, w: f32, h: f32) -> Option<[f32; 2]> {
    (w > 0.0 && h > 0.0).then(|| [(x / w).clamp(0.0, 1.0), (y / h).clamp(0.0, 1.0)])
}

/// Maps a point in the clipped viewport to normalized remote coordinates `0..=1`,
/// accounting for local zoom (`>= 1.0`) and pan offset (`<= 0.0`).
pub(super) fn at_zoomed(
    x: f32,
    y: f32,
    viewport: [f32; 2],
    zoom: f32,
    pan: [f32; 2],
) -> Option<[f32; 2]> {
    let [vw, vh] = viewport;
    if vw <= 0.0 || vh <= 0.0 || zoom <= 0.0 {
        return None;
    }
    let sw = vw * zoom;
    let sh = vh * zoom;
    Some([
        ((x - pan[0]) / sw).clamp(0.0, 1.0),
        ((y - pan[1]) / sh).clamp(0.0, 1.0),
    ])
}

pub(super) fn clamp_pan(pan: [f32; 2], viewport: [f32; 2], zoom: f32) -> [f32; 2] {
    let min_x = -(viewport[0] * (zoom - 1.0)).max(0.0);
    let min_y = -(viewport[1] * (zoom - 1.0)).max(0.0);
    [pan[0].clamp(min_x, 0.0), pan[1].clamp(min_y, 0.0)]
}

/// Whether local `Cmd` and `Ctrl` should swap for this remote OS.
pub(super) fn should_swap_cmd_ctrl(map_modifiers: bool, remote_os: Option<&str>) -> bool {
    if !map_modifiers {
        return false;
    }
    let local_mac = cfg!(target_os = "macos");
    match remote_os {
        Some("windows") => local_mac,
        Some("macos") => !local_mac,
        _ => false,
    }
}

/// Wire modifier names for `mods`, applying Mac↔Win smart mapping when enabled.
pub(super) fn wire_modifiers(
    mods: rune::Mods,
    map_modifiers: bool,
    remote_os: Option<&str>,
) -> Vec<&'static str> {
    let swap = should_swap_cmd_ctrl(map_modifiers, remote_os);
    let mut out = Vec::with_capacity(4);
    if swap {
        if remote_os == Some("windows") {
            // Mac → Windows: local Cmd maps to remote Ctrl, local Ctrl maps to remote Win.
            if mods.cmd {
                out.push("ctrl");
            }
            if mods.ctrl {
                out.push("win");
            }
        } else {
            // Windows/Linux → Mac: local Ctrl maps to remote Cmd, local Cmd/Win maps to remote Ctrl.
            if mods.ctrl {
                out.push("cmd");
            }
            if mods.cmd {
                out.push("ctrl");
            }
        }
    } else {
        if mods.cmd {
            out.push("cmd");
        }
        if mods.ctrl {
            out.push("ctrl");
        }
    }
    if mods.alt {
        out.push("alt");
    }
    if mods.shift {
        out.push("shift");
    }
    out
}

pub(super) fn zoom_modifier(remote_os: Option<&str>) -> &'static str {
    if remote_os == Some("macos") {
        "cmd"
    } else {
        "ctrl"
    }
}

pub(super) fn button_name(button: rune::PointerButton) -> &'static str {
    match button {
        rune::PointerButton::Middle => "middle",
        rune::PointerButton::Secondary => "right",
        _ => "left",
    }
}

fn punctuation_name(ch: char) -> Option<&'static str> {
    match ch {
        ',' | '<' => Some("comma"),
        '.' | '>' => Some("period"),
        '/' | '?' => Some("slash"),
        '\\' | '|' => Some("backslash"),
        '-' | '_' => Some("minus"),
        '=' | '+' => Some("equal"),
        '[' | '{' => Some("leftbracket"),
        ']' | '}' => Some("rightbracket"),
        ';' | ':' => Some("semicolon"),
        '\'' | '"' => Some("quote"),
        '`' | '~' => Some("grave"),
        _ => None,
    }
}

fn chord_key_name(raw: &str) -> Option<String> {
    if raw == " " {
        return Some("space".into());
    }
    let mut chars = raw.chars();
    let ch = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    if let Some(named) = punctuation_name(ch) {
        return Some(named.into());
    }
    ch.is_ascii_alphanumeric()
        .then(|| ch.to_ascii_lowercase().to_string())
}

/// A key pressed on this device while it holds control, as that computer's own key: what it
/// types goes as text, the rest as the key by name with what is held, as the helpers name them.
pub(super) fn pressed_with(
    event: &rune::KeyEvent,
    sticky: StickyMods,
    map_modifiers: bool,
    remote_os: Option<&str>,
) -> Option<Value> {
    use rune::Key;
    let m = sticky.merge(event.mods);
    let chord = m.cmd || m.ctrl || sticky.alt;
    let name = match &event.key {
        Key::Text(typed) if !chord => return Some(json!({"kind":"text","text":typed})),
        Key::Text(typed) => chord_key_name(typed)?,
        Key::Command(' ') => "space".into(),
        Key::Command(c) => {
            if let Some(named) = punctuation_name(*c) {
                named.into()
            } else if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase().to_string()
            } else {
                return None;
            }
        }
        Key::Enter => "return".into(),
        // The key that rubs out backwards, as on the Mac.
        Key::Backspace => "delete".into(),
        Key::Delete => "del".into(),
        Key::Left => "left".into(),
        Key::Right => "right".into(),
        Key::Up => "up".into(),
        Key::Down => "down".into(),
        Key::Home => "home".into(),
        Key::End => "end".into(),
        Key::PageUp => "page_up".into(),
        Key::PageDown => "page_down".into(),
        Key::Escape => "escape".into(),
        Key::Tab => "tab".into(),
        Key::Function(n @ 1..=12) => format!("f{n}"),
        _ => return None,
    };
    let held = wire_modifiers(m, map_modifiers, remote_os);
    let key = if held.is_empty() {
        name
    } else {
        format!("{}+{name}", held.join("+"))
    };
    Some(json!({"kind":"key","key":key}))
}

pub(super) fn attach_display(mut value: Value, display: Option<&str>) -> Value {
    if let Some(display) = display {
        value["display"] = json!(display);
    }
    value
}

pub(super) fn attach_modifiers(mut value: Value, modifiers: &[&str]) -> Value {
    if !modifiers.is_empty() {
        value["modifiers"] = json!(modifiers);
    }
    value
}

pub(super) fn move_input(x: f32, y: f32, display: Option<&str>) -> Value {
    attach_display(json!({"kind":"move","x":x,"y":y}), display)
}

pub(super) fn mouse_button_input(
    kind: &str,
    x: f32,
    y: f32,
    button: &str,
    modifiers: &[&str],
    display: Option<&str>,
) -> Value {
    attach_display(
        attach_modifiers(json!({"kind":kind,"x":x,"y":y,"button":button}), modifiers),
        display,
    )
}

/// Click without modifiers uses `kind: "click"`; clicks with modifiers use `mouse_down` + `mouse_up`
/// because `Input::Click` on the server does not carry a `modifiers` field.
pub(super) fn click_inputs(
    x: f32,
    y: f32,
    right: bool,
    count: u32,
    modifiers: &[&str],
    display: Option<&str>,
) -> Vec<Value> {
    let count = count.clamp(1, 3);
    if modifiers.is_empty() {
        return vec![attach_display(
            json!({"kind":"click","x":x,"y":y,"right":right,"count":count}),
            display,
        )];
    }
    let button = if right { "right" } else { "left" };
    let mut down = attach_display(
        attach_modifiers(
            json!({"kind":"mouse_down","x":x,"y":y,"button":button,"count":count}),
            modifiers,
        ),
        display,
    );
    if count == 1 {
        down.as_object_mut().unwrap().remove("count");
    }
    let up = mouse_button_input("mouse_up", x, y, button, modifiers, display);
    vec![down, up]
}

pub(super) fn scroll_input(
    x: f32,
    y: f32,
    dx: f32,
    dy: f32,
    smooth: bool,
    modifiers: &[&str],
    display: Option<&str>,
) -> Option<Value> {
    if smooth {
        let sx = (dx / 4.0).clamp(-100.0, 100.0);
        let sy = (dy / 4.0).clamp(-100.0, 100.0);
        if sx.abs() < 0.01 && sy.abs() < 0.01 {
            return None;
        }
        return Some(attach_display(
            attach_modifiers(
                json!({"kind":"scroll","x":x,"y":y,"dx":sx,"dy":sy,"smooth":true}),
                modifiers,
            ),
            display,
        ));
    }
    let [lx, ly] = [lines(dx), lines(dy)];
    (lx != 0 || ly != 0).then(|| {
        attach_display(
            attach_modifiers(
                json!({"kind":"scroll","x":x,"y":y,"dx":lx,"dy":ly}),
                modifiers,
            ),
            display,
        )
    })
}

/// What a finished press on the picture asks the computer to do (used on direct touch mode and
/// legacy press gestures).
#[cfg(test)]
pub(super) fn gesture(
    start: [f32; 2],
    end: [f32; 2],
    [w, h]: [f32; 2],
    clicks: u32,
    held_for: Duration,
    touch: bool,
) -> Option<Value> {
    let [x, y] = at(start[0], start[1], w, h)?;
    let [dx, dy] = [end[0] - start[0], end[1] - start[1]];
    if dx.hypot(dy) < 6.0 {
        return Some(
            json!({"kind":"click","x":x,"y":y,"right":held_for >= LONG,"count":clicks.clamp(1, 3)}),
        );
    }
    if touch {
        return Some(json!({"kind":"scroll","x":x,"y":y,"dx":lines(dx),"dy":lines(dy)}));
    }
    let [to_x, to_y] = at(end[0], end[1], w, h)?;
    Some(json!({"kind":"drag","x":x,"y":y,"to_x":to_x,"to_y":to_y}))
}
