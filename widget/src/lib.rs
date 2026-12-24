//! A widget is a script the bot writes; this runs it in QuickJS with nothing but the prelude's
//! globals. The desktop and the server share it; the website's demo evals the same prelude in a
//! Web Worker. Every call crosses as JSON through `__host`, so all hosts see the same rules.
use rquickjs::{
    context::{intrinsic, EvalOptions},
    Context, Ctx, Function, Module, Persistent, Runtime, WriteOptions,
};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, OnceLock,
    },
    time::{Duration, Instant},
};

pub mod reply;

pub const PRELUDE: &str = include_str!("../prelude.js");
pub const CODE_LIMIT: usize = 256 * 1024;
pub const MAX_SOURCES: usize = 8;
const MEMORY: usize = 16 << 20;
pub const CALL: Duration = Duration::from_millis(50);
const LOAD: Duration = Duration::from_millis(500);
pub const OWN: &str = "genmubot";
pub const LOOK: &str = "/desktop/preferences";
pub const CHANGES: [(&str, &str, &str); 7] = [
    ("PATCH", LOOK, "外观"),
    ("PATCH", "/settings", "设置"),
    ("POST", "/bots/*/messages", "给 Bot 发消息"),
    ("POST", "/tasks/*/stop", "停止任务"),
    ("POST", "/routines/*/run", "运行定时任务"),
    ("PATCH", "/routines/*", "开关定时任务"),
    ("POST", "/bots/*/processes/*/stop", "停止后台进程"),
];

pub fn fits(pattern: &str, path: &str) -> bool {
    let (mut w, mut g) = (pattern.split('/'), path.split('/'));
    loop {
        match (w.next(), g.next()) {
            (None, None) => return true,
            (Some(a), Some(b)) if a == b || (a == "*" && !b.is_empty()) => {}
            _ => return false,
        }
    }
}

pub fn change(method: &str, path: &str) -> Option<&'static str> {
    CHANGES
        .iter()
        .find(|(m, pat, _)| *m == method && fits(pat, path))
        .map(|(.., w)| *w)
}

/// Canonical JSON with sorted object keys.
pub fn canonical_json(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            let mut kv: Vec<_> = m.iter().collect();
            kv.sort_unstable_by_key(|(k, _)| *k);
            let inner: Vec<_> = kv
                .into_iter()
                .map(|(k, v)| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(k).unwrap_or_default(),
                        canonical_json(v)
                    )
                })
                .collect();
            format!("{{{}}}", inner.join(","))
        }
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(canonical_json).collect::<Vec<_>>().join(",")
        ),
        _ => v.to_string(),
    }
}

/// Validated, canonicalized widget manifest (`BTreeMap` guarantees canonical key order).
#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    pub needs: Vec<String>,
    pub sources: BTreeMap<String, Value>,
    pub schedule: Option<f64>,
    pub private: bool,
}

fn valid_ident(s: &str, upper: bool) -> bool {
    let b = s.as_bytes();
    (1..=32).contains(&b.len())
        && b[0].is_ascii_lowercase()
        && b[1..].iter().all(|c| {
            c.is_ascii_lowercase()
                || (upper && c.is_ascii_uppercase())
                || c.is_ascii_digit()
                || *c == b'_'
        })
}

fn valid_https_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    if url.chars().any(char::is_whitespace) {
        return false;
    }
    let hp = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .rsplit('@')
        .next()
        .unwrap_or("");
    let host = hp
        .strip_prefix('[')
        .map_or_else(|| hp.split(':').next(), |s| s.split(']').next());
    host.is_some_and(|h| !h.is_empty())
}

fn validate_source(name: &str, src: &Value, declared: &HashSet<&str>) -> Result<(), String> {
    let err = |m: &str| format!("Source {name}: {m}");
    if !valid_ident(name, true) {
        return Err(format!("Source name {name} must be a short identifier"));
    }
    let obj = src
        .as_object()
        .ok_or_else(|| format!("Source {name} must be an object"))?;
    let nn = |k: &str| obj.get(k).filter(|v| !v.is_null());
    if let Some(ev) = nn("every") {
        let n = ev.as_f64().ok_or_else(|| err("every must be a number"))?;
        if !n.is_finite() || (n != 0.0 && n < 60.0) {
            return Err(err("every is 0 or at least 60 seconds"));
        }
    }
    if let Some(conn) = nn("connector") {
        let ok = conn.is_string()
            && nn("get")
                .and_then(Value::as_str)
                .is_some_and(|p| p.starts_with('/'));
        return ok
            .then_some(())
            .ok_or_else(|| err("a connector source is { connector, get: \"/path\" }"));
    }
    let url = match (nn("get"), nn("post")) {
        (Some(v), None) | (None, Some(v)) => v.as_str().filter(|u| valid_https_url(u)),
        _ => None,
    }
    .ok_or_else(|| err("give get or post with an https:// address"))?;
    if url.contains("{secret:") || nn("body").is_some_and(|b| b.to_string().contains("{secret:")) {
        return Err(err("a secret only goes in headers"));
    }
    if let Some(hdrs) = nn("headers") {
        let map = hdrs
            .as_object()
            .ok_or_else(|| err("headers must be an object"))?;
        for (k, v) in map {
            let mut rest = v
                .as_str()
                .ok_or_else(|| format!("Source {name}: header {k} must be text"))?;
            while let Some(i) = rest.find("{secret:") {
                let after = &rest[i + 8..];
                let end = after
                    .find('}')
                    .ok_or_else(|| err("{secret:...} missing }"))?;
                let sec = &after[..end];
                if sec.is_empty()
                    || !sec
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                {
                    return Err(err("invalid secret placeholder"));
                }
                if !declared.contains(sec) {
                    return Err(format!("Source {name} uses secret:{sec}; add it to needs"));
                }
                rest = &after[end + 1..];
            }
        }
    }
    Ok(())
}

impl Manifest {
    /// Parses and validates a widget manifest JSON value.
    pub fn parse(m: &Value) -> Result<Self, String> {
        let arr = m["needs"]
            .as_array()
            .ok_or("Manifest needs must be an array")?;
        let (mut needs, mut declared, mut has_sched) =
            (Vec::with_capacity(arr.len()), HashSet::new(), false);
        for item in arr {
            let need = item
                .as_str()
                .ok_or("Manifest needs entries must be strings")?;
            if need == "schedule" {
                has_sched = true;
            } else if let Some(sec) = need.strip_prefix("secret:") {
                if !valid_ident(sec, false) {
                    return Err(format!("Invalid secret capability name: {need}"));
                }
                declared.insert(sec);
            } else {
                return Err(format!("Unsupported capability in needs: {need}"));
            }
            needs.push(need.to_owned());
        }
        let schedule = match m.get("schedule").filter(|s| !s.is_null()) {
            Some(s) => {
                if !has_sched {
                    return Err("A schedule needs \"schedule\" in needs".into());
                }
                let ev = s["every"]
                    .as_f64()
                    .ok_or("Manifest schedule.every must be a number")?;
                if !ev.is_finite() || ev < 300.0 {
                    return Err("Manifest schedule.every must be at least 300 seconds".into());
                }
                Some(ev)
            }
            None => None,
        };
        let src_obj = m["sources"]
            .as_object()
            .ok_or("Manifest sources must be an object")?;
        if src_obj.len() > MAX_SOURCES {
            return Err(format!(
                "Manifest sources takes up to {MAX_SOURCES} named sources"
            ));
        }
        let mut sources = BTreeMap::new();
        for (name, src) in src_obj {
            validate_source(name, src, &declared)?;
            sources.insert(name.clone(), src.clone());
        }
        Ok(Self {
            needs,
            sources,
            schedule,
            private: m["private"] == true,
        })
    }
}

#[cfg(unix)]
fn spent_nanos() -> u64 {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `t` is a live, writable timespec for the call.
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) };
    (t.tv_sec as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(t.tv_nsec as u64)
}
#[cfg(not(unix))]
fn spent_nanos() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START
        .get_or_init(Instant::now)
        .elapsed()
        .as_nanos()
        .min(u64::MAX as u128) as u64
}
#[cfg(test)]
fn spent() -> Duration {
    Duration::from_nanos(spent_nanos())
}
fn deadline_for(budget: Duration) -> u64 {
    spent_nanos().saturating_add(budget.as_nanos().min(u64::MAX as u128) as u64)
}

type WidgetIntrinsics = (
    intrinsic::Date,
    intrinsic::Eval,
    intrinsic::RegExpCompiler,
    intrinsic::RegExp,
    intrinsic::Json,
    intrinsic::Proxy,
    intrinsic::MapSet,
    intrinsic::TypedArrays,
    intrinsic::Promise,
);

/// Precompiles `PRELUDE` to QuickJS module bytecode once per process.
fn prelude_bytecode() -> &'static [u8] {
    static BYTECODE: OnceLock<Vec<u8>> = OnceLock::new();
    BYTECODE.get_or_init(|| {
        let rt = Runtime::new().expect("QuickJS runtime");
        let ctx = Context::builder()
            .with::<WidgetIntrinsics>()
            .build(&rt)
            .expect("QuickJS context");
        ctx.with(|ctx| {
            Module::declare(ctx, "prelude.js", PRELUDE)
                .expect("prelude compiles")
                .write(WriteOptions {
                    strip_source: true,
                    ..Default::default()
                })
                .expect("prelude bytecode")
        })
    })
}

fn js_error(ctx: &Ctx<'_>, fallback: Option<String>, timeout: String, with_line: bool) -> String {
    let text = ctx
        .catch()
        .as_exception()
        .map(|x| {
            let msg = x.message().unwrap_or_default();
            let line = with_line
                .then(|| {
                    x.stack()?.split("widget.js:").nth(1).map(|l| {
                        l.chars()
                            .take_while(char::is_ascii_digit)
                            .collect::<String>()
                    })
                })
                .flatten()
                .filter(|l| !l.is_empty());
            line.map_or(msg.clone(), |l| format!("widget.js:{l} {msg}"))
        })
        .or(fallback)
        .unwrap_or_default();
    if text.contains("interrupted") || text.is_empty() {
        timeout
    } else {
        text
    }
}

pub struct Widget {
    // Drop order is load-bearing: `host_fn` must drop before `context` and `_runtime`.
    host_fn: Persistent<Function<'static>>,
    context: Context,
    _runtime: Runtime,
    deadline: Arc<AtomicU64>,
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
        let deadline = Arc::new(AtomicU64::new(deadline_for(LOAD)));
        let watch = deadline.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || {
            spent_nanos() > watch.load(Ordering::Relaxed)
        })));
        let context = Context::builder()
            .with::<WidgetIntrinsics>()
            .build(&runtime)
            .map_err(|e| e.to_string())?;
        let host_fn = context.with(|ctx| {
            // SAFETY: `prelude_bytecode()` is `'static` bytecode compiled by this QuickJS runtime.
            let (_, promise) = unsafe { Module::load(ctx.clone(), prelude_bytecode()) }
                .and_then(|m| m.eval())
                .map_err(|e| e.to_string())?;
            promise.finish::<()>().map_err(|e| e.to_string())?;
            let saved = Persistent::save(
                &ctx,
                ctx.globals()
                    .get::<_, Function>("__host")
                    .map_err(|e| e.to_string())?,
            );
            let mut opts = EvalOptions::default();
            (opts.global, opts.strict, opts.filename) = (true, true, Some("widget.js".into()));
            ctx.eval_with_options::<(), _>(code, opts).map_err(|e| {
                js_error(
                    &ctx,
                    Some(e.to_string()),
                    "The code took too long to start".into(),
                    true,
                )
            })?;
            Ok::<_, String>(saved)
        })?;
        let mut w = Widget {
            host_fn,
            context,
            _runtime: runtime,
            deadline,
            manifest: Value::Null,
            initial: Value::Null,
        };
        let mut loaded = w.host("load", &json!({ "source": code }), LOAD)?;
        w.initial = loaded
            .as_object_mut()
            .and_then(|m| m.remove("initial"))
            .unwrap_or(Value::Null);
        w.manifest = loaded;
        Ok(w)
    }
    pub fn manifest(&self) -> &Value {
        &self.manifest
    }
    pub fn initial_effects(&self) -> &Value {
        &self.initial
    }
    pub fn set(&self, patch: &Value) -> Result<(), String> {
        self.host("set", patch, CALL).map(|_| ())
    }
    pub fn render(&self) -> Result<Value, String> {
        self.host("render", &Value::Null, CALL)
    }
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
    pub fn done(&self, id: u64, reply: &Value, error: Option<&str>) -> Result<Value, String> {
        self.host(
            "done",
            &json!({ "id": id, "reply": reply, "error": error }),
            CALL,
        )
    }
    pub fn schedule(&self) -> Result<Value, String> {
        self.host("schedule", &Value::Null, CALL)
    }

    /// Exercises start-up timers and interactive controls before saving.
    pub fn exercise(&self) -> Result<(), String> {
        let started = Instant::now();
        let tick = |timers: &Value, after: &str| -> Result<(), String> {
            for id in timers
                .as_array()
                .into_iter()
                .flatten()
                .take(3)
                .filter_map(|t| t[0].as_u64())
            {
                self.tick(id)
                    .map_err(|e| format!("The timer {after} failed: {e}"))?;
            }
            Ok(())
        };
        tick(&self.initial["timers"], "set at start")?;
        let (mut seed, mut done, mut last, mut tried) =
            (7u64, 0usize, String::new(), HashMap::<String, u32>::new());
        while done < 60 && started.elapsed() < Duration::from_secs(3) {
            let tree = self.render().map_err(|e| {
                if done == 0 {
                    e
                } else {
                    format!("After {last}, the view failed: {e}")
                }
            })?;
            let (mut controls, mut seen) = (vec![], HashMap::<String, u32>::new());
            collect(&tree, &mut controls);
            let Some(((h, part, key), id, turn)) = controls.iter().find_map(|c| {
                let words: Vec<_> = ["key", "label", "title", "placeholder", "source"]
                    .iter()
                    .filter_map(|k| c.1["p"][*k].as_str())
                    .collect();
                let name = format!(
                    "{}/{}/{}",
                    c.1["t"].as_str().unwrap_or(""),
                    c.2,
                    words.join("/")
                );
                let nth = seen.entry(name.clone()).or_default();
                *nth += 1;
                let id = format!("{name}#{nth}");
                let limit = match (c.1["t"].as_str(), c.2) {
                    (Some("draw"), "press") => 24,
                    (Some("draw"), _) => 12,
                    _ => 1,
                };
                let turn = tried.get(&id).copied().unwrap_or(0);
                (turn < limit).then_some((*c, id, turn as usize))
            }) else {
                break;
            };
            let (what, value) = trial(part, key, turn, &mut seed);
            let effects = self
                .event(h, &value)
                .map_err(|e| format!("{what} failed: {e}"))?;
            tick(&effects["timers"], &format!("started by {what}"))?;
            (done, last) = (done + 1, what);
            *tried.entry(id).or_default() += 1;
        }
        Ok(())
    }

    fn host(&self, op: &str, input: &Value, budget: Duration) -> Result<Value, String> {
        self.deadline.store(deadline_for(budget), Ordering::Relaxed);
        let reply: Result<String, String> = self.context.with(|ctx| {
            let host = self
                .host_fn
                .clone()
                .restore(&ctx)
                .map_err(|e| e.to_string())?;
            host.call((op, input.to_string())).map_err(|_| {
                js_error(
                    &ctx,
                    None,
                    format!("The widget took over {} ms", budget.as_millis()),
                    false,
                )
            })
        });
        let mut reply: Value = serde_json::from_str(&reply?).map_err(|e| e.to_string())?;
        if let Some(err) = reply.get("error").and_then(Value::as_str) {
            return Err(err.to_owned());
        }
        Ok(reply
            .as_object_mut()
            .and_then(|o| o.remove("ok"))
            .unwrap_or(Value::Null))
    }
}

fn collect<'a>(node: &'a Value, out: &mut Vec<(u64, &'a Value, &'static str)>) {
    if !(node["t"] == "button" && node["p"]["disabled"] == true) {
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

fn trial(part: &Value, key: &str, turn: usize, seed: &mut u64) -> (String, Value) {
    let (p, t) = (&part["p"], part["t"].as_str().unwrap_or("part"));
    if t == "draw" {
        *seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let x = ((*seed >> 33) % 1000) as f64 / 1000.0 * p["width"].as_f64().unwrap_or(1.0);
        let y = ((*seed >> 13) % 1000) as f64 / 1000.0 * p["height"].as_f64().unwrap_or(1.0);
        return match key {
            "key" => {
                let k = ["left", "right", "up", "down", "space", "enter"][turn % 6];
                (
                    format!("pressing the {k} key on the draw"),
                    json!({"key": k}),
                )
            }
            "move" => {
                let ph = ["down", "move", "up"][turn % 3];
                (
                    format!("dragging over the draw at ({x:.0}, {y:.0})"),
                    json!({"x": x, "y": y, "phase": ph}),
                )
            }
            _ => (
                format!("tapping the draw at ({x:.0}, {y:.0})"),
                json!({"x": x, "y": y}),
            ),
        };
    }
    let name = ["label", "title", "placeholder", "value"]
        .iter()
        .find_map(|k| p[*k].as_str().filter(|s| !s.is_empty()))
        .map_or(String::new(), |s| {
            format!(" \"{}\"", s.chars().take(30).collect::<String>())
        });
    match (t, key) {
        ("input", _) => {
            let typed = match p["kind"].as_str() {
                Some("number") => json!(1.0),
                Some("date") => json!("2026-01-01"),
                Some("time") => json!("09:00"),
                _ => json!("test"),
            };
            (
                format!(
                    "{} input{name} with {typed}",
                    if key == "submit" {
                        "submitting"
                    } else {
                        "typing into"
                    }
                ),
                typed,
            )
        }
        ("select" | "tabs", _) => {
            let pick = p["options"]
                .as_array()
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
