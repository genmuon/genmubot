//! A Linux computer's shell, in the Remote screen card where a desktop's picture would be. What
//! the shell says is read again and again from where the last read stopped; keys go one batch at a
//! time beside the read, and the terminal on this side is drawn from all of it.
use super::{Ask, State, TOUCH, ask, small_action, tr};
use rune::{Color, El, Span, col, el, row, text};
use rune_kit::Kit;
use serde_json::{Value, json};

/// What scrolls off the top that the wheel can bring back.
const SCROLLBACK: usize = 2000;
/// Rows at the least; the terminal fills the card's height and the columns follow its width.
const ROWS: u16 = if TOUCH { 18 } else { 24 };
/// Points of text, and of a cell's width and line for each point.
const SIZE: f32 = 13.0;
const ADVANCE: f32 = 0.61;
const LEADING: f32 = 1.35;
const PAD: f32 = 12.0;

#[derive(Default)]
pub(crate) struct Term {
    parser: Option<vt100::Parser>,
    /// The shell being shown, and how much of what it said has been drawn.
    shell: u64,
    next: u64,
    ended: bool,
    reading: bool,
    writing: bool,
    /// Keys typed while the last batch is on its way.
    outbox: String,
    resized: bool,
    cols: u16,
    rows: u16,
    /// Wheel travel short of a whole line.
    wheel: f32,
    /// The last read failed and is being asked for once more before the card says so.
    retried: bool,
    pub(super) failed: Option<String>,
    pub(super) keyboard: rune::TextEdit,
    ctrl: bool,
}

impl Term {
    fn size(&self) -> (u16, u16) {
        (self.cols.max(20), self.rows.max(ROWS))
    }
}

/// What a shell already said, for the headless `terminal` scene.
#[cfg(any(test, feature = "fixtures"))]
pub(super) fn preload(s: &mut State, cols: u16, said: &[u8]) {
    let mut parser = vt100::Parser::new(ROWS, cols, SCROLLBACK);
    s.screen.term.rows = ROWS;
    parser.process(said);
    let term = &mut s.screen.term;
    (term.parser, term.cols, term.shell, term.next) = (Some(parser), cols, 1, said.len() as u64);
    term.keyboard.focused = true;
}

pub(super) fn is_terminal(computer: &Value) -> bool {
    computer["terminal"] == true
}

fn body(s: &State, mut fields: Value, include_size: bool) -> Value {
    if include_size {
        let (cols, rows) = s.screen.term.size();
        fields["cols"] = json!(cols);
        fields["rows"] = json!(rows);
    }
    fields
}

/// The next read, unless one is out, layout has not measured yet, or the shell has ended.
pub(super) fn read(s: &mut State) {
    let term = &s.screen.term;
    if term.cols == 0 || term.reading || term.ended || term.failed.is_some() {
        return;
    }
    let fields = json!({"shell":term.shell,"from":term.next});
    // Send dimensions only when attaching to a shell; passive reads omit them so two devices of
    // different widths never fight over TIOCSWINSZ.
    let request = body(s, fields, term.shell == 0);
    s.screen.term.reading = ask(s, Ask::Terminal(request));
}

fn restart(s: &mut State) {
    let term = &mut s.screen.term;
    if term.writing {
        return;
    }
    (term.ended, term.failed, term.retried, term.resized) = (false, None, false, false);
    term.outbox.clear();
    let request = body(s, json!({"restart":true,"input":""}), true);
    s.screen.term.writing = ask(s, Ask::Terminal(request));
    s.screen.term.keyboard.focused = true;
}

fn retry(s: &mut State) {
    let term = &mut s.screen.term;
    (term.failed, term.retried) = (None, false);
    read(s);
    pump(s);
}

fn send(s: &mut State, keys: &str) {
    let term = &mut s.screen.term;
    if term.ended || keys.is_empty() {
        return;
    }
    // Typing goes to the bottom, as in any terminal.
    if let Some(parser) = &mut term.parser {
        parser.screen_mut().set_scrollback(0);
    }
    term.outbox.push_str(keys);
    pump(s);
}

fn pump(s: &mut State) {
    let term = &s.screen.term;
    if term.cols == 0
        || term.writing
        || term.failed.is_some()
        || (term.outbox.is_empty() && !term.resized)
    {
        return;
    }
    let keys = std::mem::take(&mut s.screen.term.outbox);
    let include_size = std::mem::take(&mut s.screen.term.resized);
    let request = body(s, json!({"input":keys}), include_size);
    s.screen.term.writing = ask(s, Ask::Terminal(request));
}

/// A reply to a read or a batch of keys. Whether the card changed.
pub(super) fn apply(
    s: &mut State,
    asked: &Value,
    reply: Result<Value, String>,
    shown: bool,
) -> bool {
    let wrote = asked.get("input").is_some();
    let term = &mut s.screen.term;
    if wrote {
        term.writing = false;
    } else {
        term.reading = false;
    }
    if !shown {
        return false;
    }
    let reply = match reply {
        Ok(reply) => reply,
        // The relay ends a connection now and then: once is not yet worth the owner's click.
        Err(_) if !term.retried => {
            term.retried = true;
            if wrote {
                // Known limit: a batch that failed on its way is typed again; one that landed and
                // only lost its answer would be typed twice. Rare enough to leave.
                let keys = asked["input"].as_str().unwrap_or_default();
                term.outbox.insert_str(0, keys);
                if asked.get("cols").is_some() {
                    term.resized = true;
                }
            }
            read(s);
            pump(s);
            return false;
        }
        Err(error) => {
            term.failed = Some(error);
            return true;
        }
    };
    term.retried = false;
    if wrote {
        if asked["restart"] == true {
            term.parser = None;
            term.shell = 0;
            term.next = 0;
        }
        pump(s);
        read(s);
        return false;
    }
    let (cols, rows) = term.size();
    let fresh = reply["shell"].as_u64() != Some(term.shell)
        || reply["from"].as_u64() != Some(term.next)
        || term.parser.is_none();
    if fresh {
        term.parser = Some(vt100::Parser::new(rows, cols, SCROLLBACK));
    }
    use base64::Engine;
    let said = reply["data"]
        .as_str()
        .and_then(|data| base64::engine::general_purpose::STANDARD.decode(data).ok())
        .unwrap_or_default();
    if let Some(parser) = &mut term.parser {
        parser.process(&said);
    }
    term.shell = reply["shell"].as_u64().unwrap_or_default();
    term.next = reply["next"].as_u64().unwrap_or(term.next);
    term.ended = reply["alive"] == false;
    read(s);
    fresh || !said.is_empty() || s.screen.term.ended
}

/// The terminal's size in cells; first layout starts reading, later resizes notify the shell.
fn laid_out(s: &mut State, [width, height]: [f32; 2], size: f32, lead: f32) {
    let cols = (((width - 2.0 * PAD) / (size * ADVANCE)).floor() as u16).clamp(20, 500);
    let rows = (((height - 2.0 * PAD) / lead).floor() as u16).clamp(ROWS, 200);
    let term = &mut s.screen.term;
    if (term.cols, term.rows) == (cols, rows) {
        return;
    }
    let first = term.cols == 0;
    (term.cols, term.rows) = (cols, rows);
    if let Some(parser) = &mut term.parser {
        parser.screen_mut().set_size(rows, cols);
    }
    if first {
        read(s);
        pump(s);
    } else {
        term.resized = true;
        pump(s);
    }
}

fn control_char(c: char) -> Option<String> {
    let c = c.to_ascii_lowercase();
    match c {
        'a'..='z' => Some(((c as u8 - b'a' + 1) as char).to_string()),
        '[' => Some("\x1b".into()),
        '\\' => Some("\x1c".into()),
        ']' => Some("\x1d".into()),
        ' ' | '@' | '2' => Some("\0".into()),
        _ => None,
    }
}

/// The bytes a key means to a terminal: what it types, Ctrl's control codes, and the escapes
/// for keys that type nothing.
fn keys(event: &rune::KeyEvent, application: bool, ctrl: bool) -> Option<String> {
    use rune::Key;
    let m = event.mods;
    let arrow = |c: char| match application {
        true => format!("\x1bO{c}"),
        false => format!("\x1b[{c}"),
    };
    let alt = |typed: String| match m.alt {
        true => format!("\x1b{typed}"),
        false => typed,
    };
    Some(match &event.key {
        // Ctrl itself off macOS arrives as the shortcut key; there it is the terminal's Ctrl,
        // except for pasting.
        Key::Command(c) if !cfg!(target_os = "macos") && *c != 'v' => control_char(*c)?,
        Key::Command(_) => return None,
        // Only one ASCII key can be a control code. Keep composed text intact.
        Key::Text(typed) if typed.len() == 1 && ((m.ctrl && !m.cmd) || ctrl) => {
            control_char(typed.chars().next()?).unwrap_or_else(|| typed.clone())
        }
        Key::Text(typed) => alt(typed.clone()),
        Key::Enter => alt("\r".into()),
        Key::Backspace => alt("\x7f".into()),
        Key::Tab if m.shift => "\x1b[Z".into(),
        Key::Tab => "\t".into(),
        Key::Escape => "\x1b".into(),
        Key::Up => arrow('A'),
        Key::Down => arrow('B'),
        Key::Right => arrow('C'),
        Key::Left => arrow('D'),
        Key::Home => "\x1b[H".into(),
        Key::End => "\x1b[F".into(),
        Key::PageUp => "\x1b[5~".into(),
        Key::PageDown => "\x1b[6~".into(),
        Key::Delete => "\x1b[3~".into(),
        Key::Insert => "\x1b[2~".into(),
        Key::Function(n @ 1..=4) => format!("\x1bO{}", (b'P' + n - 1) as char),
        Key::Function(n @ 5..=12) => {
            let code = [15, 17, 18, 19, 20, 21, 23, 24][*n as usize - 5];
            format!("\x1b[{code}~")
        }
        _ => return None,
    })
}

struct Palette {
    fg: Color,
    bg: Color,
    ansi: [Color; 16],
}

fn hex(value: &str) -> Color {
    crate::theme::parse(value).unwrap_or_default()
}

fn rgb(r: u8, g: u8, b: u8) -> Color {
    hex(&format!("#{r:02x}{g:02x}{b:02x}"))
}

/// The sixteen colours, readable on this look's own background: light text on dark, dark on
/// light, white and black swapped on light so neither disappears.
fn palette(k: &Kit) -> Palette {
    let dark = [
        "#3a3a44", "#f2777a", "#7fd88f", "#e9c46a", "#72a9ff", "#c99cf0", "#5cd1d1", "#d6d6dc",
        "#6c6c7a", "#ff9396", "#9ce8aa", "#f6d98b", "#94bfff", "#ddb6f6", "#88e2e2", "#f5f5f7",
    ];
    let light = [
        "#2a2a31", "#c8323c", "#1f8a3e", "#986600", "#2160d4", "#9140bb", "#0d7f87", "#6a6a75",
        "#55555f", "#de4450", "#2a9d4c", "#ad7800", "#3779ea", "#a857d2", "#159aa3", "#1d1d22",
    ];
    let ansi = if k.dark { dark } else { light }.map(hex);
    Palette {
        fg: k.c.text_base,
        bg: hex(if k.dark { "#141418" } else { "#fbfbfd" }),
        ansi,
    }
}

fn color(p: &Palette, c: vt100::Color, fallback: Color) -> Color {
    match c {
        vt100::Color::Default => fallback,
        vt100::Color::Idx(n @ 0..=15) => p.ansi[n as usize],
        vt100::Color::Idx(n @ 16..=231) => {
            let n = n - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            rgb(level(n / 36), level(n / 6 % 6), level(n % 6))
        }
        vt100::Color::Idx(n) => {
            let v = 8 + (n - 232) * 10;
            rgb(v, v, v)
        }
        vt100::Color::Rgb(r, g, b) => rgb(r, g, b),
    }
}

/// One line of cells as text and the runs of it that are styled.
fn line(screen: &vt100::Screen, row: u16, p: &Palette, cursor: Option<u16>) -> (String, Vec<Span>) {
    let (_, cols) = screen.size();
    let (mut said, mut spans) = (String::new(), Vec::<Span>::new());
    for c in 0..cols {
        let Some(cell) = screen.cell(row, c) else {
            continue;
        };
        if cell.is_wide_continuation() {
            continue;
        }
        let start = said.len();
        said.push_str(if cell.has_contents() {
            cell.contents()
        } else {
            " "
        });
        let (mut fg, mut bg) = (
            color(p, cell.fgcolor(), p.fg),
            color(p, cell.bgcolor(), p.bg),
        );
        if cell.bold()
            && let vt100::Color::Idx(n @ 0..=7) = cell.fgcolor()
        {
            fg = p.ansi[n as usize + 8];
        }
        if cell.inverse() != (cursor == Some(c)) {
            (fg, bg) = (bg, fg);
        }
        if cell.dim() {
            fg = crate::theme::mix_srgb(fg, bg, 0.45);
        }
        let mut span = Span::new(start, said.len());
        if fg != p.fg {
            span = span.color(fg);
        }
        if bg != p.bg {
            span = span.bg(bg, 0.0);
        }
        if cell.bold() {
            span = span.bold();
        }
        if cell.underline() {
            span = span.underline(fg);
        }
        if span == Span::new(start, said.len()) {
            continue;
        }
        // One run for neighbours styled alike.
        match spans.last_mut() {
            Some(last)
                if last.end as usize == start
                    && Span {
                        start: last.start,
                        end: last.end,
                        ..span.clone()
                    } == *last =>
            {
                last.end = said.len() as u32;
            }
            _ => spans.push(span),
        }
    }
    let kept = said.trim_end_matches(' ').len();
    let reach = spans.last().map_or(0, |span| span.end as usize);
    said.truncate(kept.max(reach));
    (said, spans)
}

fn shell_lines(s: &State, k: &Kit, p: &Palette, style: rune::TextStyle, lead: f32) -> El {
    let term = &s.screen.term;
    let mut lines = col().w_full();
    let Some(parser) = &term.parser else {
        if term.failed.is_some() {
            return lines;
        }
        let note = if term.ended {
            tr("终端会话已结束")
        } else if !s.ready {
            tr("后台尚未连接")
        } else {
            tr("正在连接终端…")
        };
        return lines.child(text(note).font(style).color(k.c.text_muted));
    };
    let screen = parser.screen();
    let (rows, _) = screen.size();
    let (cursor_row, cursor_col) = screen.cursor_position();
    let shows_cursor = !screen.hide_cursor() && screen.scrollback() == 0 && !term.ended;
    for r in 0..rows {
        let cursor = (shows_cursor && r == cursor_row).then_some(cursor_col);
        let (said, spans) = line(screen, r, p, cursor);
        lines = lines.child(text(said).spans(spans).font(style).color(p.fg).h(lead));
    }
    lines
}

fn key(k: &Kit, name: &'static str, label: &'static str, keys: &'static str) -> El {
    small_action(k, &format!("terminal-key-{name}"), label, false, move |s| {
        send(s, keys)
    })
}

/// Keys a phone's own keyboard lacks.
fn phone_keys(s: &State, k: &Kit) -> El {
    let ctrl = s.screen.term.ctrl;
    let app = s
        .screen
        .term
        .parser
        .as_ref()
        .is_some_and(|parser| parser.screen().application_cursor());
    let (up, down, left, right) = if app {
        ("\x1bOA", "\x1bOB", "\x1bOD", "\x1bOC")
    } else {
        ("\x1b[A", "\x1b[B", "\x1b[D", "\x1b[C")
    };
    row()
        .w_full()
        .gap(6.0)
        .flex_wrap()
        .child(key(k, "esc", "Esc", "\x1b"))
        .child(key(k, "tab", "Tab", "\t"))
        .child(small_action(
            k,
            "terminal-key-ctrl",
            if ctrl { "Ctrl ✓" } else { "Ctrl" },
            false,
            |s| {
                s.screen.term.ctrl = !s.screen.term.ctrl;
                s.screen.term.keyboard.focused = true;
            },
        ))
        .child(key(k, "up", "↑", up))
        .child(key(k, "down", "↓", down))
        .child(key(k, "left", "←", left))
        .child(key(k, "right", "→", right))
}

pub(super) fn page(s: &State, k: &Kit, docked: bool) -> El {
    let p = palette(k);
    let size = crate::theme::line(k, SIZE);
    let lead = (size * LEADING).round();
    let style = crate::theme::font(k, SIZE, 400.0).mono().lh(lead);
    let term = &s.screen.term;
    let min_box_h = if docked {
        0.0
    } else {
        ROWS as f32 * lead + 2.0 * PAD
    };
    let box_ = el()
        .key("terminal-screen")
        .role("log")
        .label(tr("终端"))
        .w_full()
        .min_h(min_box_h)
        .grow(1.0)
        .padding(PAD)
        .radius(crate::theme::radius::MD)
        .clip_rounded(crate::theme::radius::MD)
        .fill(p.bg)
        .border(1.0, crate::theme::separator(k))
        .child(shell_lines(s, k, &p, style, lead))
        .on_layout(move |s: &mut State, rect| laid_out(s, [rect[2], rect[3]], size, lead))
        .on_press(|s: &mut State| s.screen.term.keyboard.focused = true)
        .on_wheel(move |s: &mut State, wheel, _| {
            let term = &mut s.screen.term;
            let Some(parser) = &mut term.parser else {
                return false;
            };
            let screen = parser.screen_mut();
            // A full-screen program has no history above it.
            if screen.alternate_screen() {
                return false;
            }
            term.wheel += wheel.dy;
            let lines = (term.wheel / lead) as i64;
            term.wheel -= lines as f32 * lead;
            let back = (screen.scrollback() as i64 + lines).clamp(0, SCROLLBACK as i64);
            screen.set_scrollback(back as usize);
            true
        });
    let keyboard = crate::theme::focus_ring(
        k,
        rune::text_input(&term.keyboard, style)
            .key("terminal-keyboard")
            .label(tr("终端"))
            .without_field_menu()
            .w_full()
            .min_h(0.0)
            .color(Color::TRANSPARENT)
            .caret(Color::TRANSPARENT, Color::TRANSPARENT)
            .on_edit(|s: &mut State| &mut s.screen.term.keyboard)
            .on_input_key(|s: &mut State, event, _| {
                let application = s
                    .screen
                    .term
                    .parser
                    .as_ref()
                    .is_some_and(|parser| parser.screen().application_cursor());
                let Some(typed) = keys(event, application, s.screen.term.ctrl) else {
                    return false;
                };
                s.screen.term.ctrl = false;
                send(s, &typed);
                true
            })
            .on_input_change(|s: &mut State, _| {
                let typed = s.screen.term.keyboard.text.clone();
                s.screen.term.keyboard.clear();
                if typed.is_empty() || !s.screen.term.keyboard.focused {
                    return;
                }
                if std::mem::take(&mut s.screen.term.ctrl) {
                    let mut chars = typed.chars();
                    if let (Some(ch), None) = (chars.next(), chars.next())
                        && let Some(ctrl) = control_char(ch)
                    {
                        send(s, &ctrl);
                        return;
                    }
                }
                // A paste's line breaks are Return, as a terminal takes them.
                let typed = typed.replace("\r\n", "\r").replace('\n', "\r");
                send(s, &typed);
            })
            .child(box_),
        crate::theme::radius::MD,
    );
    let mut page = col().w_full().min_h(0.0).grow(1.0).gap(10.0);
    if let Some(failed) = &term.failed {
        let reason = if failed.trim().is_empty() {
            tr("终端连接失败")
        } else {
            failed.clone()
        };
        page = page.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(crate::view::notice::danger(k, reason).grow(1.0))
                .child(super::super::line_action(
                    k,
                    "terminal-retry",
                    "重试",
                    !s.ready,
                    retry,
                )),
        );
    }
    if term.ended {
        page = page.child(
            crate::theme::card(k).px(10.0).py(6.0).child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(crate::view::muted_selectable(tr("终端已结束"), k).grow(1.0))
                    .child(super::super::line_action(
                        k,
                        "terminal-restart",
                        "重新打开",
                        !s.ready,
                        restart,
                    )),
            ),
        );
    }
    page = page.child(keyboard.min_h(0.0).grow(1.0));
    if TOUCH && !term.ended {
        page = page.child(phone_keys(s, k));
    }
    page
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(key: rune::Key, mods: rune::Mods) -> rune::KeyEvent {
        rune::KeyEvent { key, mods }
    }

    #[test]
    fn the_terminal_fills_a_tall_sheet_and_still_scrolls_in_a_short_one() {
        use rune::{Env, Runtime};
        // The bottoms of the terminal and of the sheet's scroll viewport.
        let bottoms = |size: (f32, f32)| {
            let mut s = State::default();
            crate::fixtures::terminal(&mut s);
            let mut rt = Runtime::new(s, crate::fixtures::window, size, Env::new(false, 1.0));
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let bottom = |key: &str| {
                let [_, y, _, h] = rt
                    .elements()
                    .into_iter()
                    .find(|e| e.key.as_deref() == Some(key))
                    .unwrap_or_else(|| panic!("no {key}"))
                    .rect;
                y + h
            };
            (bottom("terminal-screen"), bottom("settings-page-scroll"))
        };
        let (screen, sheet) = bottoms((1280.0, 1100.0));
        assert!(
            sheet - screen < 40.0,
            "terminal ends at {screen}, sheet at {sheet}"
        );
        let (screen, sheet) = bottoms((1180.0, 560.0));
        assert!(
            screen > sheet,
            "terminal ends at {screen}, sheet at {sheet}"
        );
    }

    #[test]
    fn scrolling_up_brings_back_what_left_the_screen_however_slowly() {
        use rune::{Env, Runtime};
        let mut s = State::default();
        crate::fixtures::terminal(&mut s);
        let said: String = (0..300).map(|n| format!("line {n}\r\n")).collect();
        preload(&mut s, 80, said.as_bytes());
        let mut rt = Runtime::new(
            s,
            crate::fixtures::window,
            (1280.0, 900.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt.find("terminal-screen").unwrap();
        let mut wheel = |dy: f32| {
            rt.wheel_xy(x, y, 0.0, dy);
            rt.frame(0.0);
            let parser = rt.state.screen.term.parser.as_ref().unwrap();
            parser.screen().scrollback()
        };
        assert_eq!(wheel(-90.0), 0);
        let up = wheel(90.0);
        assert!(up >= 4, "{up}");
        // A trackpad's small steps add up.
        let slow = (0..30).map(|_| wheel(3.0)).last().unwrap();
        assert!(slow >= 2 * up - 1, "{up} {slow}");
        assert_eq!(wheel(-4000.0), 0);
    }

    #[test]
    fn terminal_failure_is_shown_once() {
        let message = tr("终端连接失败");
        for reason in [message.clone(), String::new()] {
            let mut s = State {
                ready: true,
                fixture: true,
                ..Default::default()
            };
            s.screen.term.failed = Some(reason);
            let mut rt = rune::Runtime::new(
                s,
                |s, _| page(s, &crate::theme::kit(false), false),
                (448.0, 680.0),
                rune::Env::new(false, 1.0),
            );
            rt.frame(0.0);
            assert!(rt.find("terminal-retry").is_some());
            assert_eq!(
                rt.elements()
                    .iter()
                    .filter(|e| e.text.as_deref() == Some(message.as_str()))
                    .count(),
                1
            );
        }
    }

    #[test]
    fn ctrl_preserves_text_batches() {
        use rune::{Key, Mods};
        let text = || Key::Text("café".into());
        let none = Mods::default();
        let ctrl = Mods { ctrl: true, ..none };
        for (mods, sticky) in [(ctrl, false), (none, true)] {
            assert_eq!(keys(&event(text(), mods), false, sticky).unwrap(), "café");
        }
    }

    #[test]
    fn keys_become_what_a_terminal_reads() {
        use rune::{Key, Mods};
        let none = Mods::default();
        let ctrl = Mods { ctrl: true, ..none };
        let typed = |key, mods, app| keys(&event(key, mods), app, false);
        assert_eq!(typed(Key::Text("a".into()), none, false).unwrap(), "a");
        assert_eq!(typed(Key::Text("c".into()), ctrl, false).unwrap(), "\x03");
        assert_eq!(typed(Key::Enter, none, false).unwrap(), "\r");
        assert_eq!(typed(Key::Backspace, none, false).unwrap(), "\x7f");
        assert_eq!(typed(Key::Up, none, false).unwrap(), "\x1b[A");
        assert_eq!(typed(Key::Up, none, true).unwrap(), "\x1bOA");
        assert_eq!(typed(Key::Function(5), none, false).unwrap(), "\x1b[15~");
        // Pasting stays the platform's own.
        assert!(typed(Key::Command('v'), Mods { cmd: true, ..none }, false).is_none());
        // The phone's Ctrl key holds for the next letter.
        assert_eq!(
            keys(&event(Key::Text("d".into()), none), false, true).unwrap(),
            "\x04"
        );
    }

    #[test]
    fn colours_and_the_cursor_come_out_as_runs() {
        let k = crate::theme::kit(true);
        let p = palette(&k);
        let mut parser = vt100::Parser::new(2, 20, 0);
        parser.process(b"\x1b[31mred\x1b[0m plain");
        let (said, spans) = line(parser.screen(), 0, &p, Some(9));
        // The cursor's blank cell is kept; the rest of the line's blanks are not.
        assert_eq!(said, "red plain ");
        assert_eq!((spans[0].start, spans[0].end), (0, 3));
        assert_eq!(spans[0].color, Some(p.ansi[1]));
        // The cursor is the one cell drawn the other way round.
        assert_eq!((spans[1].start, spans[1].end), (9, 10));
        assert_eq!(spans[1].bg, Some(p.fg));
    }

    #[test]
    fn first_read_waits_for_layout_and_passive_reads_omit_size() {
        let mut s = State {
            ready: true,
            backend_session: Some(1),
            panel: Some(super::super::PAGE.into()),
            ..Default::default()
        };
        s.screen.chosen = Some("linux-1".into());
        s.screen.computers = Some(json!({
            "computers": [{"id": "linux-1", "name": "Linux", "os": "linux", "online": true, "terminal": true}]
        }));
        // Before layout measures real dimensions, read() waits instead of sending 20x24.
        read(&mut s);
        assert!(s.actions.is_empty());
        assert!(!s.screen.term.reading);

        let pop_terminal = |s: &mut State| -> Value {
            let action = match s.actions.pop().expect("expected terminal action") {
                crate::model::Action::Scoped { action, .. } => *action,
                action => action,
            };
            let crate::model::Action::Screen(req) = action else {
                panic!("expected Action::Screen");
            };
            let Ask::Terminal(body) = req.ask else {
                panic!("expected Ask::Terminal");
            };
            body
        };

        // First layout measures cols/rows and triggers the initial attach read with size.
        laid_out(&mut s, [680.0, 480.0], 13.0, 18.0);
        let first_body = pop_terminal(&mut s);
        assert_eq!(first_body["cols"], json!(s.screen.term.cols));
        assert_eq!(first_body["rows"], json!(s.screen.term.rows));
        assert!(s.screen.term.cols > 20);

        // After attaching (shell > 0), passive reads omit cols/rows so two devices never fight.
        let reply = json!({"shell": 7, "from": 0, "data": "", "next": 0, "alive": true});
        assert!(apply(&mut s, &first_body, Ok(reply), true));
        let next_body = pop_terminal(&mut s);
        assert!(next_body.get("cols").is_none());
        assert!(next_body.get("rows").is_none());

        // When hidden, apply clears in-flight state without scheduling another read.
        let reply2 = json!({"shell": 7, "from": 0, "data": "", "next": 0, "alive": true});
        assert!(!apply(&mut s, &next_body, Ok(reply2), false));
        assert!(!s.screen.term.reading);
        assert!(s.actions.is_empty());
    }
}
