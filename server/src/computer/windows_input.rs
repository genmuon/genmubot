//! Input bookkeeping shared by the Windows adapter and memory-only tests.
use super::screen::{Button as MouseButton, Input};
use std::time::{Duration, Instant};

const FAILED: &str = "Windows 没有接受这次操作，可能是前台窗口以管理员身份运行。";
const EXPIRED: &str = "电脑操作所属会话已变化。";
const VK_RETURN: u16 = 0x0d;
const VK_CONTROL: u16 = 0x11;
const VK_SHIFT: u16 = 0x10;
const VK_MENU: u16 = 0x12;
const VK_LWIN: u16 = 0x5b;
const VK_TAB: u16 = 0x09;
const VK_SPACE: u16 = 0x20;
const VK_ESCAPE: u16 = 0x1b;
const VK_BACK: u16 = 0x08;
const VK_DELETE: u16 = 0x2e;
const VK_INSERT: u16 = 0x2d;
const VK_CAPITAL: u16 = 0x14;
const VK_UP: u16 = 0x26;
const VK_DOWN: u16 = 0x28;
const VK_LEFT: u16 = 0x25;
const VK_RIGHT: u16 = 0x27;
const VK_HOME: u16 = 0x24;
const VK_END: u16 = 0x23;
const VK_PRIOR: u16 = 0x21;
const VK_NEXT: u16 = 0x22;
const VK_F1: u16 = 0x70;
const VK_OEM_1: u16 = 0xba; // ;
const VK_OEM_PLUS: u16 = 0xbb; // =
const VK_OEM_COMMA: u16 = 0xbc; // ,
const VK_OEM_MINUS: u16 = 0xbd; // -
const VK_OEM_PERIOD: u16 = 0xbe; // .
const VK_OEM_2: u16 = 0xbf; // /
const VK_OEM_3: u16 = 0xc0; // `
const VK_OEM_4: u16 = 0xdb; // [
const VK_OEM_5: u16 = 0xdc; // \
const VK_OEM_6: u16 = 0xdd; // ]
const VK_OEM_7: u16 = 0xde; // '

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Button {
    Key(u16),
    Unicode(u16),
    Mouse(MouseButton),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Event {
    Down(Button),
    Up(Button),
    Wheel { horizontal: bool, amount: i32 },
}

pub(super) trait Desktop {
    fn send(&mut self, events: &[Event]) -> usize;
    fn pressed(&self, button: Button) -> bool;
    fn at(&mut self, x: f64, y: f64, display: Option<&str>) -> Result<(), String>;
    fn pause(&mut self);
    fn double_click_time(&self) -> Duration;
}

#[derive(Default)]
pub(super) struct State {
    /// Transient downs owned by the currently executing atomic operation (or failed cleanup).
    down: Vec<Button>,
    /// Persistent downs explicitly opened by `MouseDown` / `KeyDown` until `MouseUp` / `KeyUp` or `release()`.
    held: Vec<Button>,
    clicked: Option<Instant>,
}

impl State {
    pub(super) const fn new() -> Self {
        Self {
            down: Vec::new(),
            held: Vec::new(),
            clicked: None,
        }
    }

    fn delivered(&mut self, events: &[Event]) {
        for event in events {
            match *event {
                Event::Down(button) if !self.down.contains(&button) => self.down.push(button),
                Event::Up(button) => self.down.retain(|down| *down != button),
                _ => {}
            }
        }
    }

    /// Releases only transient downs from atomic operations (leaving caller-held MouseDown/KeyDown intact).
    fn release_transient(&mut self, desktop: &mut impl Desktop) -> Result<(), String> {
        if self.down.is_empty() {
            return Ok(());
        }
        let events: Vec<_> = self.down.iter().rev().copied().map(Event::Up).collect();
        let sent = desktop.send(&events).min(events.len());
        self.delivered(&events[..sent]);
        if sent == events.len() {
            Ok(())
        } else {
            Err(FAILED.into())
        }
    }

    /// Releases every outstanding down (both transient and caller-held) on takeover handback or lock.
    pub(super) fn release(&mut self, desktop: &mut impl Desktop) -> Result<(), String> {
        let transient_result = self.release_transient(desktop);
        let held_result = if self.held.is_empty() {
            Ok(())
        } else {
            let events: Vec<_> = self.held.iter().rev().copied().map(Event::Up).collect();
            let sent = desktop.send(&events).min(events.len());
            for event in &events[..sent] {
                if let Event::Up(button) = *event {
                    self.held.retain(|b| *b != button);
                }
            }
            if sent == events.len() {
                Ok(())
            } else {
                Err(FAILED.into())
            }
        };
        transient_result.and(held_result)
    }

    pub(super) fn input(
        &mut self,
        input: Input,
        desktop: &mut impl Desktop,
        mut current: impl FnMut() -> bool,
    ) -> Result<(), String> {
        // An unsuccessful transient release still belongs to the old operation. Finish it before
        // starting anything else, including an operation from the next login.
        self.release_transient(desktop)?;
        let mut operation = Operation {
            state: self,
            desktop,
        };
        operation.run(input, &mut current)
    }
}

struct Operation<'a, D: Desktop> {
    state: &'a mut State,
    desktop: &'a mut D,
}

impl<D: Desktop> Drop for Operation<'_, D> {
    fn drop(&mut self) {
        // Also runs on an early return or unwind. A failed transient release remains in State.down.
        let _ = self.state.release_transient(self.desktop);
    }
}

fn check(current: &mut impl FnMut() -> bool) -> Result<(), String> {
    if current() {
        Ok(())
    } else {
        Err(EXPIRED.into())
    }
}

fn press(button: Button) -> [Event; 2] {
    [Event::Down(button), Event::Up(button)]
}

fn modifier_vk(name: &str) -> Option<u16> {
    match name.trim().to_ascii_lowercase().as_str() {
        "cmd" | "command" | "ctrl" | "control" | "meta" => Some(VK_CONTROL),
        "shift" => Some(VK_SHIFT),
        "alt" | "option" => Some(VK_MENU),
        "super" | "win" => Some(VK_LWIN),
        _ => None,
    }
}

fn resolve_key(name: &str) -> Option<u16> {
    let lower = name.trim().to_ascii_lowercase();
    if let Some(mod_vk) = modifier_vk(&lower) {
        return Some(mod_vk);
    }
    let named = match lower.as_str() {
        "return" | "enter" => VK_RETURN,
        "tab" => VK_TAB,
        "space" => VK_SPACE,
        "escape" | "esc" => VK_ESCAPE,
        "delete" | "backspace" => VK_BACK,
        "del" | "forwarddelete" => VK_DELETE,
        "insert" => VK_INSERT,
        "capslock" | "caps_lock" => VK_CAPITAL,
        "up" => VK_UP,
        "down" => VK_DOWN,
        "left" => VK_LEFT,
        "right" => VK_RIGHT,
        "home" => VK_HOME,
        "end" => VK_END,
        "page_up" | "pageup" => VK_PRIOR,
        "page_down" | "pagedown" => VK_NEXT,
        "comma" | "," => VK_OEM_COMMA,
        "period" | "." => VK_OEM_PERIOD,
        "slash" | "/" => VK_OEM_2,
        "backslash" | "\\" => VK_OEM_5,
        "minus" | "-" => VK_OEM_MINUS,
        "equal" | "=" => VK_OEM_PLUS,
        "leftbracket" | "[" => VK_OEM_4,
        "rightbracket" | "]" => VK_OEM_6,
        "semicolon" | ";" => VK_OEM_1,
        "quote" | "'" => VK_OEM_7,
        "grave" | "`" => VK_OEM_3,
        _ => match lower.as_bytes() {
            [c @ (b'a'..=b'z' | b'0'..=b'9')] => u16::from(c.to_ascii_uppercase()),
            [b'f', n @ ..] => match std::str::from_utf8(n).ok()?.parse::<u16>().ok()? {
                n @ 1..=24 => VK_F1 + n - 1,
                _ => return None,
            },
            _ => return None,
        },
    };
    Some(named)
}

fn modifier_vks(modifiers: &[String]) -> Result<Vec<u16>, String> {
    let mut out = Vec::with_capacity(modifiers.len());
    for m in modifiers {
        let vk = modifier_vk(m).ok_or_else(|| "不支持这个按键。".to_owned())?;
        if !out.contains(&vk) {
            out.push(vk);
        }
    }
    Ok(out)
}

impl<D: Desktop> Operation<'_, D> {
    fn send(&mut self, events: &[Event], current: &mut impl FnMut() -> bool) -> Result<(), String> {
        check(current)?;
        let mut owned = self.state.down.clone();
        let mut filtered = Vec::with_capacity(events.len());
        for &event in events {
            match event {
                Event::Down(button) => {
                    if !owned.contains(&button)
                        && (self.state.held.contains(&button) || self.desktop.pressed(button))
                    {
                        // Modifiers already held locally (or via KeyDown) may take part in a
                        // shortcut, but neither their down nor their matching up belongs to
                        // this transient operation.
                        if matches!(button, Button::Mouse(_)) {
                            return Err(FAILED.into());
                        }
                        continue;
                    }
                    if !owned.contains(&button) {
                        owned.push(button);
                    }
                }
                Event::Up(button) => {
                    if !owned.contains(&button) {
                        continue;
                    }
                    owned.retain(|down| *down != button);
                }
                Event::Wheel { .. } => {}
            }
            filtered.push(event);
        }
        if filtered.is_empty() {
            return Ok(());
        }
        check(current)?;
        let sent = self.desktop.send(&filtered).min(filtered.len());
        self.state.delivered(&filtered[..sent]);
        if sent == filtered.len() {
            Ok(())
        } else {
            Err(FAILED.into())
        }
    }

    fn send_held_down(
        &mut self,
        button: Button,
        current: &mut impl FnMut() -> bool,
    ) -> Result<(), String> {
        check(current)?;
        if !self.state.held.contains(&button) && self.desktop.pressed(button) {
            if matches!(button, Button::Mouse(_)) {
                return Err(FAILED.into());
            }
            return Ok(());
        }
        let sent = self.desktop.send(&[Event::Down(button)]);
        if sent == 1 {
            if !self.state.held.contains(&button) {
                self.state.held.push(button);
            }
            Ok(())
        } else {
            Err(FAILED.into())
        }
    }

    fn send_held_up(
        &mut self,
        button: Button,
        current: &mut impl FnMut() -> bool,
    ) -> Result<(), String> {
        check(current)?;
        if !self.state.held.contains(&button) {
            return Ok(());
        }
        let sent = self.desktop.send(&[Event::Up(button)]);
        if sent == 1 {
            self.state.held.retain(|b| *b != button);
            Ok(())
        } else {
            Err(FAILED.into())
        }
    }

    fn at(
        &mut self,
        x: f64,
        y: f64,
        display: Option<&str>,
        current: &mut impl FnMut() -> bool,
    ) -> Result<(), String> {
        check(current)?;
        self.desktop.at(x, y, display)
    }

    fn run(&mut self, input: Input, current: &mut impl FnMut() -> bool) -> Result<(), String> {
        check(current)?;
        match input {
            Input::Click {
                x,
                y,
                right,
                button,
                count,
                display,
            } => {
                let btn = button.unwrap_or(if right {
                    MouseButton::Right
                } else {
                    MouseButton::Left
                });
                if self.desktop.pressed(Button::Mouse(btn)) {
                    return Err(FAILED.into());
                }
                self.at(x, y, display.as_deref(), current)?;
                let soon = self
                    .state
                    .clicked
                    .is_some_and(|last| last.elapsed() < self.desktop.double_click_time());
                let presses = if soon { 1 } else { count };
                let events: Vec<_> = (0..presses)
                    .flat_map(|_| press(Button::Mouse(btn)))
                    .collect();
                self.send(&events, current)?;
                self.state.clicked = Some(Instant::now());
            }
            Input::Drag {
                x,
                y,
                to_x,
                to_y,
                display,
            } => {
                if self.desktop.pressed(Button::Mouse(MouseButton::Left)) {
                    return Err(FAILED.into());
                }
                self.at(x, y, display.as_deref(), current)?;
                self.send(&[Event::Down(Button::Mouse(MouseButton::Left))], current)?;
                for step in 1..=12 {
                    let along = f64::from(step) / 12.0;
                    self.at(
                        x + (to_x - x) * along,
                        y + (to_y - y) * along,
                        display.as_deref(),
                        current,
                    )?;
                    check(current)?;
                    self.desktop.pause();
                    check(current)?;
                }
                self.send(&[Event::Up(Button::Mouse(MouseButton::Left))], current)?;
            }
            Input::Move { x, y, display } => {
                self.at(x, y, display.as_deref(), current)?;
            }
            Input::MouseDown {
                x,
                y,
                button,
                count,
                modifiers,
                display,
            } => {
                let mods = modifier_vks(&modifiers)?;
                self.at(x, y, display.as_deref(), current)?;
                if !mods.is_empty() {
                    let downs: Vec<_> = mods
                        .iter()
                        .map(|&vk| Event::Down(Button::Key(vk)))
                        .collect();
                    self.send(&downs, current)?;
                }
                for _ in 1..count {
                    self.send(&press(Button::Mouse(button)), current)?;
                }
                self.send_held_down(Button::Mouse(button), current)?;
                if !mods.is_empty() {
                    let ups: Vec<_> = mods
                        .iter()
                        .rev()
                        .map(|&vk| Event::Up(Button::Key(vk)))
                        .collect();
                    self.send(&ups, current)?;
                }
            }
            Input::MouseUp {
                x,
                y,
                button,
                modifiers,
                display,
            } => {
                let mods = modifier_vks(&modifiers)?;
                self.at(x, y, display.as_deref(), current)?;
                if !mods.is_empty() {
                    let downs: Vec<_> = mods
                        .iter()
                        .map(|&vk| Event::Down(Button::Key(vk)))
                        .collect();
                    self.send(&downs, current)?;
                }
                self.send_held_up(Button::Mouse(button), current)?;
                if !mods.is_empty() {
                    let ups: Vec<_> = mods
                        .iter()
                        .rev()
                        .map(|&vk| Event::Up(Button::Key(vk)))
                        .collect();
                    self.send(&ups, current)?;
                }
            }
            Input::Scroll {
                x,
                y,
                dx,
                dy,
                smooth,
                modifiers,
                display,
            } => {
                let mods = modifier_vks(&modifiers)?;
                self.at(x, y, display.as_deref(), current)?;
                if !mods.is_empty() {
                    let downs: Vec<_> = mods
                        .iter()
                        .map(|&vk| Event::Down(Button::Key(vk)))
                        .collect();
                    self.send(&downs, current)?;
                }
                let scale = |v: f64| -> i32 {
                    if smooth {
                        let scaled = (v * 15.0).round() as i32;
                        if scaled == 0 && v != 0.0 {
                            if v > 0.0 {
                                1
                            } else {
                                -1
                            }
                        } else {
                            scaled.clamp(-2400, 2400)
                        }
                    } else {
                        (v.round() as i32) * 40
                    }
                };
                for (horizontal, amount) in [(false, scale(dy)), (true, -scale(dx))] {
                    if amount != 0 {
                        self.send(&[Event::Wheel { horizontal, amount }], current)?;
                    }
                }
                if !mods.is_empty() {
                    let ups: Vec<_> = mods
                        .iter()
                        .rev()
                        .map(|&vk| Event::Up(Button::Key(vk)))
                        .collect();
                    self.send(&ups, current)?;
                }
            }
            Input::Text { text } => {
                let events: Vec<_> = text
                    .encode_utf16()
                    .filter(|unit| *unit != 13)
                    .flat_map(|unit| {
                        press(if unit == 10 {
                            Button::Key(VK_RETURN)
                        } else {
                            Button::Unicode(unit)
                        })
                    })
                    .collect();
                self.send(&events, current)?;
            }
            Input::Key { key } => {
                self.send(&chord(&key).ok_or("不支持这个按键。")?, current)?;
            }
            Input::KeyDown { key } => {
                let vk = resolve_key(&key).ok_or("不支持这个按键。")?;
                self.send_held_down(Button::Key(vk), current)?;
            }
            Input::KeyUp { key } => {
                let vk = resolve_key(&key).ok_or("不支持这个按键。")?;
                self.send_held_up(Button::Key(vk), current)?;
            }
        }
        Ok(())
    }
}

fn chord(spec: &str) -> Option<Vec<Event>> {
    let spec = spec.to_ascii_lowercase();
    let mut parts: Vec<&str> = spec.split('+').map(str::trim).collect();
    let last = parts.pop()?;
    let mut modifiers = Vec::new();
    for part in parts {
        let key = modifier_vk(part)?;
        if !modifiers.contains(&key) {
            modifiers.push(key);
        }
    }
    let named = resolve_key(last)?;
    let mut events: Vec<_> = modifiers
        .iter()
        .map(|&key| Event::Down(Button::Key(key)))
        .collect();
    events.extend(press(Button::Key(named)));
    events.extend(
        modifiers
            .iter()
            .rev()
            .map(|&key| Event::Up(Button::Key(key))),
    );
    Some(events)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    #[derive(Default)]
    struct Memory {
        down: Vec<Button>,
        calls: Vec<Vec<Event>>,
        limits: VecDeque<usize>,
        positions: Vec<(f64, f64, Option<String>)>,
        fail_at: Option<usize>,
        cancel_on_pause: Option<Rc<Cell<bool>>>,
    }

    impl Desktop for Memory {
        fn send(&mut self, events: &[Event]) -> usize {
            self.calls.push(events.to_vec());
            let sent = self
                .limits
                .pop_front()
                .unwrap_or(events.len())
                .min(events.len());
            for event in &events[..sent] {
                match *event {
                    Event::Down(button) if !self.down.contains(&button) => self.down.push(button),
                    Event::Up(button) => self.down.retain(|down| *down != button),
                    _ => {}
                }
            }
            sent
        }
        fn pressed(&self, button: Button) -> bool {
            self.down.contains(&button)
        }
        fn at(&mut self, x: f64, y: f64, display: Option<&str>) -> Result<(), String> {
            self.positions.push((x, y, display.map(str::to_owned)));
            if self.fail_at == Some(self.positions.len()) {
                Err("无法移动指针。".into())
            } else {
                Ok(())
            }
        }
        fn pause(&mut self) {
            if let Some(current) = &self.cancel_on_pause {
                current.set(false);
            }
        }
        fn double_click_time(&self) -> Duration {
            Duration::from_millis(500)
        }
    }

    fn drag() -> Input {
        Input::Drag {
            x: 0.1,
            y: 0.2,
            to_x: 0.8,
            to_y: 0.9,
            display: None,
        }
    }

    #[test]
    fn every_shortcut_prefix_releases_only_delivered_downs() {
        let events = chord("ctrl+shift+c").unwrap();
        for prefix in 0..events.len() {
            let mut state = State::new();
            let mut desktop = Memory {
                limits: [prefix].into(),
                ..Default::default()
            };
            assert!(state
                .input(
                    Input::Key {
                        key: "ctrl+shift+c".into()
                    },
                    &mut desktop,
                    || true
                )
                .is_err());
            assert!(state.down.is_empty(), "prefix {prefix}");
            assert!(desktop.down.is_empty(), "prefix {prefix}");
            let expected = match prefix {
                0 => vec![],
                1 | 5 => vec![Event::Up(Button::Key(0x11))],
                2 | 4 => vec![Event::Up(Button::Key(0x10)), Event::Up(Button::Key(0x11))],
                3 => vec![
                    Event::Up(Button::Key(0x43)),
                    Event::Up(Button::Key(0x10)),
                    Event::Up(Button::Key(0x11)),
                ],
                _ => unreachable!(),
            };
            assert_eq!(desktop.calls.get(1).cloned().unwrap_or_default(), expected);
        }
    }

    #[test]
    fn partial_click_and_unicode_are_released() {
        for input in [
            Input::Click {
                x: 0.5,
                y: 0.5,
                right: true,
                button: None,
                count: 1,
                display: None,
            },
            Input::Text {
                text: "🦀".into()
            },
        ] {
            let mut state = State::new();
            let mut desktop = Memory {
                limits: [1].into(),
                ..Default::default()
            };
            assert!(state.input(input, &mut desktop, || true).is_err());
            assert!(state.down.is_empty());
            assert!(desktop.down.is_empty());
            let Event::Down(button) = desktop.calls[0][0] else {
                panic!()
            };
            assert_eq!(desktop.calls[1], vec![Event::Up(button)]);
        }
    }

    #[test]
    fn failed_drag_move_releases_without_continuing() {
        let mut state = State::new();
        let mut desktop = Memory {
            fail_at: Some(3),
            ..Default::default()
        };
        assert_eq!(
            state.input(drag(), &mut desktop, || true),
            Err("无法移动指针。".into())
        );
        assert_eq!(desktop.positions.len(), 3);
        assert_eq!(
            desktop.calls,
            vec![
                vec![Event::Down(Button::Mouse(MouseButton::Left))],
                vec![Event::Up(Button::Mouse(MouseButton::Left))]
            ]
        );
        assert!(desktop.down.is_empty());
    }

    #[test]
    fn cancelled_or_shutting_down_drag_stops_after_pause_and_releases() {
        for _reason in ["session cancelled", "server shutting down"] {
            let current = Rc::new(Cell::new(true));
            let mut state = State::new();
            let mut desktop = Memory {
                cancel_on_pause: Some(current.clone()),
                ..Default::default()
            };
            assert_eq!(
                state.input(drag(), &mut desktop, || current.get()),
                Err(EXPIRED.into())
            );
            assert_eq!(desktop.positions.len(), 2);
            assert_eq!(
                desktop.calls.last().unwrap(),
                &vec![Event::Up(Button::Mouse(MouseButton::Left))]
            );
            assert!(desktop.down.is_empty());
        }
    }

    #[test]
    fn locally_held_keys_and_mouse_are_not_released() {
        let mut state = State::new();
        for (vk, key) in [
            (0x11, "ctrl+c"),
            (0x10, "shift+tab"),
            (0x12, "alt+c"),
            (0x5b, "win+c"),
            (0x43, "c"),
        ] {
            let local = Button::Key(vk);
            let mut desktop = Memory {
                down: vec![local],
                ..Default::default()
            };
            state
                .input(Input::Key { key: key.into() }, &mut desktop, || true)
                .unwrap();
            assert_eq!(desktop.down, vec![local]);
            assert!(desktop
                .calls
                .iter()
                .flatten()
                .all(|event| { *event != Event::Down(local) && *event != Event::Up(local) }));
        }
        for (btn, right) in [(MouseButton::Left, false), (MouseButton::Right, true)] {
            let mut desktop = Memory {
                down: vec![Button::Mouse(btn)],
                ..Default::default()
            };
            let input = if right {
                Input::Click {
                    x: 0.5,
                    y: 0.5,
                    right,
                    button: None,
                    count: 1,
                    display: None,
                }
            } else {
                drag()
            };
            assert!(state.input(input, &mut desktop, || true).is_err());
            assert!(desktop.calls.is_empty());
            assert!(desktop.positions.is_empty());
            assert_eq!(desktop.down, vec![Button::Mouse(btn)]);
        }
    }

    #[test]
    fn failed_cleanup_is_retained_and_must_finish_before_new_input() {
        let mut state = State::new();
        let mut desktop = Memory {
            limits: [2, 1, 0].into(),
            ..Default::default()
        };
        let input = || Input::Key {
            key: "ctrl+shift+c".into(),
        };
        assert!(state.input(input(), &mut desktop, || true).is_err());
        assert_eq!(state.down, vec![Button::Key(0x11)]);
        assert!(state.input(input(), &mut desktop, || true).is_err());
        assert_eq!(desktop.calls.len(), 3);
        assert_eq!(desktop.calls[2], vec![Event::Up(Button::Key(0x11))]);
        state.release(&mut desktop).unwrap();
        assert!(state.down.is_empty());
        assert!(desktop.down.is_empty());
        state.input(input(), &mut desktop, || true).unwrap();
    }

    #[test]
    fn normal_inputs_keep_order_and_release_everything() {
        let mut state = State::new();
        let mut desktop = Memory::default();
        state
            .input(
                Input::Text {
                    text: "A\r\n🦀".into(),
                },
                &mut desktop,
                || true,
            )
            .unwrap();
        assert_eq!(desktop.calls[0].len(), 8);
        assert_eq!(&desktop.calls[0][2..4], &press(Button::Key(0x0d)));
        state.input(drag(), &mut desktop, || true).unwrap();
        assert_eq!(desktop.positions.len(), 13);
        state
            .input(
                Input::Scroll {
                    x: 0.1,
                    y: 0.2,
                    dx: 2.0,
                    dy: -3.0,
                    smooth: false,
                    modifiers: vec![],
                    display: None,
                },
                &mut desktop,
                || true,
            )
            .unwrap();
        assert_eq!(
            desktop.calls[desktop.calls.len() - 2],
            vec![Event::Wheel {
                horizontal: false,
                amount: -120
            }]
        );
        assert_eq!(
            desktop.calls.last().unwrap(),
            &vec![Event::Wheel {
                horizontal: true,
                amount: -80
            }]
        );
        assert!(desktop.down.is_empty());
        assert!(state.down.is_empty());
        assert_eq!(chord("ctrl+cmd+c"), chord("ctrl+c"));
    }

    #[test]
    fn extended_inputs_middle_mouse_key_hold_smooth_scroll_and_punctuation_work() {
        let mut state = State::new();
        let mut desktop = Memory::default();

        // Move with display target.
        state
            .input(
                Input::Move {
                    x: 0.25,
                    y: 0.75,
                    display: Some("DISPLAY2".into()),
                },
                &mut desktop,
                || true,
            )
            .unwrap();
        assert_eq!(
            desktop.positions.last().unwrap(),
            &(0.25, 0.75, Some("DISPLAY2".into()))
        );

        // MouseDown (Middle) persists across Move until MouseUp.
        state
            .input(
                Input::MouseDown {
                    x: 0.3,
                    y: 0.3,
                    button: MouseButton::Middle,
                    count: 1,
                    modifiers: vec![],
                    display: None,
                },
                &mut desktop,
                || true,
            )
            .unwrap();
        assert_eq!(desktop.down, vec![Button::Mouse(MouseButton::Middle)]);

        state
            .input(
                Input::Move {
                    x: 0.6,
                    y: 0.6,
                    display: None,
                },
                &mut desktop,
                || true,
            )
            .unwrap();
        assert_eq!(desktop.down, vec![Button::Mouse(MouseButton::Middle)]);

        state
            .input(
                Input::MouseUp {
                    x: 0.6,
                    y: 0.6,
                    button: MouseButton::Middle,
                    modifiers: vec![],
                    display: None,
                },
                &mut desktop,
                || true,
            )
            .unwrap();
        assert!(desktop.down.is_empty());

        // KeyDown persists until KeyUp or full release().
        state
            .input(
                Input::KeyDown {
                    key: "shift".into(),
                },
                &mut desktop,
                || true,
            )
            .unwrap();
        state
            .input(
                Input::KeyDown {
                    key: "comma".into(),
                },
                &mut desktop,
                || true,
            )
            .unwrap();
        assert_eq!(
            desktop.down,
            vec![Button::Key(VK_SHIFT), Button::Key(VK_OEM_COMMA)]
        );
        state.release(&mut desktop).unwrap();
        assert!(desktop.down.is_empty());
        assert!(state.held.is_empty());

        // Smooth scroll with ctrl modifier (zoom gesture).
        state
            .input(
                Input::Scroll {
                    x: 0.5,
                    y: 0.5,
                    dx: 0.0,
                    dy: 0.5,
                    smooth: true,
                    modifiers: vec!["ctrl".into()],
                    display: None,
                },
                &mut desktop,
                || true,
            )
            .unwrap();
        assert!(desktop.down.is_empty());

        // All required punctuation keycodes resolve cleanly.
        for (name, sym, expected_vk) in [
            ("comma", ",", VK_OEM_COMMA),
            ("period", ".", VK_OEM_PERIOD),
            ("slash", "/", VK_OEM_2),
            ("backslash", "\\", VK_OEM_5),
            ("minus", "-", VK_OEM_MINUS),
            ("equal", "=", VK_OEM_PLUS),
            ("leftbracket", "[", VK_OEM_4),
            ("rightbracket", "]", VK_OEM_6),
            ("semicolon", ";", VK_OEM_1),
            ("quote", "'", VK_OEM_7),
            ("grave", "`", VK_OEM_3),
        ] {
            assert_eq!(resolve_key(name), Some(expected_vk), "{name}");
            assert_eq!(resolve_key(sym), Some(expected_vk), "{sym}");
        }
    }

    #[test]
    fn release_attempts_both_transient_and_held_even_when_transient_fails() {
        let mut state = State::new();
        let mut desktop = Memory::default();
        // Hold Shift persistently.
        state
            .input(
                Input::KeyDown {
                    key: "shift".into(),
                },
                &mut desktop,
                || true,
            )
            .unwrap();
        // Leave a transient Ctrl down that fails initial Drop cleanup.
        desktop.limits = [1, 0].into();
        assert!(state
            .input(
                Input::Key {
                    key: "ctrl+c".into(),
                },
                &mut desktop,
                || true,
            )
            .is_err());
        assert_eq!(state.down, vec![Button::Key(VK_CONTROL)]);
        assert_eq!(state.held, vec![Button::Key(VK_SHIFT)]);

        // On release(): transient release fails (0 sent), while held Shift release still succeeds.
        desktop.limits = [0, 1].into();
        assert!(state.release(&mut desktop).is_err());
        assert_eq!(state.down, vec![Button::Key(VK_CONTROL)]);
        assert!(state.held.is_empty());
        assert!(!desktop.down.contains(&Button::Key(VK_SHIFT)));
    }
}
