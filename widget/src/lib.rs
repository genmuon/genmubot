//! A widget is a script the bot writes; this runs it in QuickJS with nothing but the prelude's
//! globals. The desktop and the server share it; the website's demo evals the same prelude in a
//! Web Worker. Every call crosses as JSON through `__host`, so all hosts see the same rules.
use rquickjs::{context::EvalOptions, Context, Function, Runtime};
use serde_json::{json, Value};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub mod reply;

pub const PRELUDE: &str = include_str!("../prelude.js");
/// Code a bot may save.
pub const CODE_LIMIT: usize = 256 * 1024;
const MEMORY: usize = 16 << 20;
/// One render, event or timer, in this thread's CPU time: a busy computer slows a widget down
/// without making it fail.
pub const CALL: Duration = Duration::from_millis(50);
/// Loading also compiles the code.
const LOAD: Duration = Duration::from_millis(500);

/// Genmubot itself, the connector a widget names to read or change the app it runs in.
pub const OWN: &str = "genmubot";
/// What `request()` may change there, as the app's own API takes it (`*` is one segment), and
/// what that is called: the server refuses anything else, the host says it on the confirm card
/// and the Bot reads it in the widget tool's instructions. Left out on purpose: approving what
/// waits (a widget can read it), sign-in and payments, connected accounts, another computer, a
/// Bot's permissions and persona, and anything that deletes.
pub const CHANGES: [(&str, &str, &str); 7] = [
    ("PATCH", LOOK, "外观"),
    ("PATCH", "/settings", "设置"),
    ("POST", "/bots/*/messages", "给 Bot 发消息"),
    ("POST", "/tasks/*/stop", "停止任务"),
    ("POST", "/routines/*/run", "运行定时任务"),
    ("PATCH", "/routines/*", "开关定时任务"),
    ("POST", "/bots/*/processes/*/stop", "停止后台进程"),
];
/// Only a current user event may change the look without a separate confirmation.
pub const LOOK: &str = "/desktop/preferences";

/// Whether `path` is the address `pattern` names.
pub fn fits(pattern: &str, path: &str) -> bool {
    let (mut wanted, mut given) = (pattern.split('/'), path.split('/'));
    loop {
        match (wanted.next(), given.next()) {
            (None, None) => return true,
            (Some(w), Some(g)) if w == g || (w == "*" && !g.is_empty()) => {}
            _ => return false,
        }
    }
}

/// What this request to Genmubot changes, or None when a widget may not make it.
pub fn change(method: &str, path: &str) -> Option<&'static str> {
    CHANGES
        .iter()
        .find(|(m, pattern, _)| *m == method && fits(pattern, path))
        .map(|(.., what)| *what)
}

/// CPU time this thread has used. QuickJS asks the interrupt handler on the thread running the
/// code, the same thread `host` sets the deadline on.
#[cfg(unix)]
fn spent() -> Duration {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `t` is a live, writable timespec for the call.
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) };
    Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
}
// Known limit: wall clock on Windows, GetThreadTimes if widgets time out there under load.
#[cfg(not(unix))]
fn spent() -> Duration {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed()
}

pub struct Widget {
    context: Context,
    _runtime: Runtime,
    deadline: Arc<Mutex<Duration>>,
    manifest: Value,
    initial: Value,
}

impl Widget {
    /// Runs `code` once and returns it with what it declared, or the first error.
    pub fn load(code: &str) -> Result<Widget, String> {
        if code.trim().is_empty() || code.len() > CODE_LIMIT {
            return Err("A widget is code of up to 256 KB".into());
        }
        let runtime = Runtime::new().map_err(|e| e.to_string())?;
        runtime.set_memory_limit(MEMORY);
        runtime.set_max_stack_size(512 << 10);
        let deadline = Arc::new(Mutex::new(spent() + LOAD));
        let watch = deadline.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || spent() > *watch.lock().unwrap())));
        let context = Context::full(&runtime).map_err(|e| e.to_string())?;
        context.with(|ctx| {
            let eval = |source: &str, file: &str| {
                let mut options = EvalOptions::default();
                options.global = true;
                options.strict = true;
                options.filename = Some(file.into());
                ctx.eval_with_options::<(), _>(source, options)
                    .map_err(|e| {
                        let thrown = ctx.catch();
                        let text = thrown
                            .as_exception()
                            .map(|x| {
                                let line = x.stack().and_then(|s| {
                                    s.split("widget.js:").nth(1).map(|l| {
                                        l.chars()
                                            .take_while(char::is_ascii_digit)
                                            .collect::<String>()
                                    })
                                });
                                match line {
                                    Some(line) if !line.is_empty() => format!(
                                        "widget.js:{line} {}",
                                        x.message().unwrap_or_default()
                                    ),
                                    _ => x.message().unwrap_or_default(),
                                }
                            })
                            .unwrap_or_else(|| e.to_string());
                        if text.contains("interrupted") {
                            "The code took too long to start".to_string()
                        } else {
                            text
                        }
                    })
            };
            eval(PRELUDE, "prelude.js")?;
            eval(code, "widget.js")?;
            Ok::<_, String>(())
        })?;
        let mut widget = Widget {
            context,
            _runtime: runtime,
            deadline,
            manifest: Value::Null,
            initial: Value::Null,
        };
        let mut loaded = widget.host("load", &json!({ "source": code }), LOAD)?;
        widget.initial = loaded
            .as_object_mut()
            .and_then(|manifest| manifest.remove("initial"))
            .unwrap_or(Value::Null);
        widget.manifest = loaded;
        Ok(widget)
    }
    /// `{needs, sources, schedule, private}` as the code declared them.
    pub fn manifest(&self) -> &Value {
        &self.manifest
    }
    /// Effects produced while starting the program, including the complete timer list.
    /// The host applies these once before the first render and only ticks while visible.
    pub fn initial_effects(&self) -> &Value {
        &self.initial
    }
    /// Merges into what `view` and handlers see: data, errors, kept, width, locale, currency,
    /// dark, bot_id, island_id.
    pub fn set(&self, patch: &Value) -> Result<(), String> {
        self.host("set", patch, CALL).map(|_| ())
    }
    /// The checked part tree; handlers are `{"$h": n}` until the next render.
    pub fn render(&self) -> Result<Value, String> {
        self.host("render", &Value::Null, CALL)
    }
    /// A press, change or submit. Effects: `{keep?, requests, open, refresh, timers?, notify}`.
    pub fn event(&self, handler: u64, value: &Value) -> Result<Value, String> {
        self.host(
            "event",
            &json!({ "handler": handler, "value": value }),
            CALL,
        )
    }
    pub fn tick(&self, timer: u64) -> Result<Value, String> {
        self.host("tick", &json!({ "timer": timer }), CALL)
    }
    /// The reply to a `request()` the owner confirmed, or why it failed.
    pub fn done(&self, id: u64, reply: &Value, error: Option<&str>) -> Result<Value, String> {
        self.host(
            "done",
            &json!({ "id": id, "reply": reply, "error": error }),
            CALL,
        )
    }
    /// The server's timed run; only here may the code `notify()`.
    pub fn schedule(&self) -> Result<Value, String> {
        self.host("schedule", &Value::Null, CALL)
    }
    /// What a save tries before it keeps the code: the start-up timers once, then each control
    /// pressed, typed into or switched in turn, redrawing after each, as an owner would. The
    /// first error names what was being done. Effects go nowhere, so nothing is kept or sent.
    pub fn exercise(&self) -> Result<(), String> {
        let started = Instant::now();
        let tick = |timers: &Value, after: &str| -> Result<(), String> {
            for timer in timers.as_array().into_iter().flatten().take(3) {
                if let Some(id) = timer[0].as_u64() {
                    self.tick(id)
                        .map_err(|e| format!("The timer {after} failed: {e}"))?;
                }
            }
            Ok(())
        };
        tick(&self.initial["timers"], "set at start")?;
        let mut seed: u64 = 7;
        let mut done = 0;
        let mut last = String::new();
        // Controls come and go as the view changes, so each is known by what it is, not where it
        // was: a newly shown form or button gets its turn. A draw is tapped up to 24 times, and
        // dragged over and typed on 12 times each, every phase and key in turn.
        let mut tried: std::collections::HashMap<String, u32> = Default::default();
        // Known limit: one pass over the controls with set test values; a fuller fuzz if bots slip past it.
        while done < 60 && started.elapsed() < Duration::from_secs(3) {
            let tree = self.render().map_err(|e| match done {
                0 => e,
                _ => format!("After {last}, the view failed: {e}"),
            })?;
            let mut controls = vec![];
            collect(&tree, &mut controls);
            let mut seen: std::collections::HashMap<String, u32> = Default::default();
            let next = controls.iter().find_map(|control| {
                let name = identity(control.1, control.2);
                let nth = seen.entry(name.clone()).or_default();
                *nth += 1;
                let id = format!("{name}#{nth}");
                let limit = match (control.1["t"].as_str(), control.2) {
                    (Some("draw"), "press") => 24,
                    (Some("draw"), _) => 12,
                    _ => 1,
                };
                let turn = tried.get(&id).copied().unwrap_or(0);
                (turn < limit).then_some((control, id, turn as usize))
            });
            let Some((handler, what, value, id)) = next.map(|((h, part, key), id, turn)| {
                if part["t"] == "draw" {
                    seed = seed
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    let wide = part["p"]["width"].as_f64().unwrap_or(1.0);
                    let high = part["p"]["height"].as_f64().unwrap_or(1.0);
                    let x = ((seed >> 33) % 1000) as f64 / 1000.0 * wide;
                    let y = ((seed >> 13) % 1000) as f64 / 1000.0 * high;
                    match *key {
                        "key" => {
                            let name = ["left", "right", "up", "down", "space", "enter"][turn % 6];
                            let what = format!("pressing the {name} key on the draw");
                            (*h, what, json!({"key": name}), id)
                        }
                        "move" => {
                            let phase = ["down", "move", "up"][turn % 3];
                            let what = format!("dragging over the draw at ({x:.0}, {y:.0})");
                            (*h, what, json!({"x": x, "y": y, "phase": phase}), id)
                        }
                        _ => {
                            let what = format!("tapping the draw at ({x:.0}, {y:.0})");
                            (*h, what, json!({"x": x, "y": y}), id)
                        }
                    }
                } else {
                    let (what, value) = trial(part, key);
                    (*h, what, value, id)
                }
            }) else {
                break;
            };
            let effects = self
                .event(handler, &value)
                .map_err(|e| format!("{what} failed: {e}"))?;
            tick(&effects["timers"], &format!("started by {what}"))?;
            done += 1;
            last = what;
            *tried.entry(id).or_default() += 1;
        }
        Ok(())
    }
    fn host(&self, op: &str, input: &Value, budget: Duration) -> Result<Value, String> {
        *self.deadline.lock().unwrap() = spent() + budget;
        let reply: Result<String, String> = self.context.with(|ctx| {
            let host: Function = ctx.globals().get("__host").map_err(|e| e.to_string())?;
            host.call((op, input.to_string())).map_err(|_| {
                let thrown = ctx.catch();
                let message = thrown
                    .as_exception()
                    .and_then(|x| x.message())
                    .unwrap_or_default();
                if message.contains("interrupted") || message.is_empty() {
                    format!("The widget took over {} ms", budget.as_millis())
                } else {
                    message
                }
            })
        });
        let reply: Value = serde_json::from_str(&reply?).map_err(|e| e.to_string())?;
        match reply.get("error").and_then(Value::as_str) {
            Some(error) => Err(error.to_string()),
            None => Ok(reply["ok"].clone()),
        }
    }
}

/// Every control in a drawn tree: its handler, the part and which of its handlers it is.
fn collect<'a>(node: &'a Value, out: &mut Vec<(u64, &'a Value, &'static str)>) {
    let disabled_button = node["t"] == "button" && node["p"]["disabled"] == true;
    if !disabled_button {
        for key in ["press", "change", "submit", "move", "key"] {
            if let Some(h) = node["p"][key]["$h"].as_u64() {
                out.push((h, node, key));
            }
        }
    }
    for child in node["c"].as_array().into_iter().flatten() {
        collect(child, out);
    }
}
/// A control as the owner sees it: its kind, which handler, and its fixed words. Values are left
/// out, since typing into an input changes them.
fn identity(part: &Value, key: &str) -> String {
    let p = &part["p"];
    let words: Vec<&str> = ["key", "label", "title", "placeholder", "source"]
        .iter()
        .filter_map(|k| p[*k].as_str())
        .collect();
    format!(
        "{}/{key}/{}",
        part["t"].as_str().unwrap_or(""),
        words.join("/")
    )
}
/// What an owner might do with a control, in words for the error, and the value it sends.
fn trial(part: &Value, key: &str) -> (String, Value) {
    let p = &part["p"];
    let name = ["label", "title", "placeholder", "value"]
        .iter()
        .find_map(|k| p[*k].as_str().filter(|s| !s.is_empty()))
        .map_or(String::new(), |s| {
            format!(" \"{}\"", s.chars().take(30).collect::<String>())
        });
    let t = part["t"].as_str().unwrap_or("part");
    match (t, key) {
        ("input", _) => {
            // As the hosts send it: a number input gives a number.
            let typed = match p["kind"].as_str() {
                Some("number") => json!(1.0),
                Some("date") => json!("2026-01-01"),
                Some("time") => json!("09:00"),
                _ => json!("test"),
            };
            let verb = if key == "submit" {
                "submitting"
            } else {
                "typing into"
            };
            (format!("{verb} input{name} with {typed}"), typed)
        }
        ("select" | "tabs", _) => {
            let options = p["options"].as_array();
            let pick = options
                .and_then(|o| o.get(1).or(o.first()))
                .map_or(Value::Null, |o| o["value"].clone());
            (format!("choosing {pick} in {t}"), pick)
        }
        ("toggle" | "check", _) => (format!("switching {t}{name}"), json!(p["value"] != true)),
        ("slider", _) => {
            let to = p["max"].as_f64().or(p["value"].as_f64()).unwrap_or(1.0);
            (format!("moving slider{name} to {to}"), json!(to))
        }
        _ => (format!("pressing {t}{name}"), Value::Null),
    }
}

#[cfg(test)]
mod tests;
