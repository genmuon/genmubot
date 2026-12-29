//! What's left of each subscription right now, for the menu bar, the tray and the usage page.
//! Each CLI answers for itself, so this never reads, holds or sends a login.
use crate::{hooks, providers, usage, ApiResult, App};
use axum::{
    extract::{Query, State},
    Json,
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

const POLL_SECONDS: i64 = 300;
/// A check that failed or found nothing (a CLI still signing in) is tried again soon.
const RETRY_SECONDS: i64 = 15;
const FIVE_HOURS: i64 = 300;
const WEEK: i64 = 10_080;
const CLAUDE_ASK: &[u8] =
    b"{\"type\":\"control_request\",\"request_id\":\"usage\",\"request\":{\"subtype\":\"get_usage\"}}\n";
const CODEX_ASK: &[u8] = b"{\"method\":\"initialize\",\"id\":1,\"params\":{\"clientInfo\":{\"name\":\"genmubot\",\"version\":\"0\"}}}\n{\"method\":\"initialized\"}\n{\"method\":\"account/rateLimits/read\",\"id\":2}\n";

/// Tells the rings apart on the menu bar and the usage page.
const COLORS: [(&str, &str); 3] = [
    ("claude", "#D97757"),
    ("codex", "#10A37F"),
    ("antigravity", "#4285F4"),
];

#[derive(Default)]
struct Feed {
    due: i64,
    limits: Vec<Value>,
}
#[derive(Default)]
pub struct Limits {
    feeds: Mutex<HashMap<&'static str, Feed>>,
}
impl Limits {
    /// In the background: callers get what is known so far, or wait for the checks it started.
    pub fn refresh(self: &Arc<Self>, a: &crate::App) -> Vec<tokio::task::JoinHandle<()>> {
        ["claude", "codex"]
            .into_iter()
            .filter_map(|provider| self.refresh_feed(a, provider))
            .collect()
    }

    /// After a sign-in, sign-out or upgrade: the next look asks every CLI again.
    pub fn forget(&self) {
        for feed in self.feeds.lock().unwrap().values_mut() {
            feed.due = 0;
        }
    }

    /// Antigravity's quota command starts a CLI process. Do not run it for background-only users
    /// until a client actually requests this workbench's quota board.
    fn refresh_antigravity(self: &Arc<Self>, a: &App) -> Option<tokio::task::JoinHandle<()>> {
        self.refresh_feed(a, "antigravity")
    }

    fn refresh_feed(
        self: &Arc<Self>,
        a: &App,
        provider: &'static str,
    ) -> Option<tokio::task::JoinHandle<()>> {
        if a.hooks.test() || !crate::runner::ENABLED || a.cli.upgrading(provider) {
            return None;
        }
        let now = crate::time_util::now();
        {
            let mut feeds = self.feeds.lock().unwrap();
            let feed = feeds.entry(provider).or_default();
            if now < feed.due {
                return None;
            }
            feed.due = now + POLL_SECONDS;
        }
        let limits = self.clone();
        let a = a.clone();
        Some(tokio::spawn(async move {
            let found = match provider {
                "claude" => claude(&a).await,
                "antigravity" => antigravity(&a).await,
                _ => codex(&a, &a.probes).await,
            };
            limits.heard(provider, found, crate::time_util::now());
        }))
    }
    fn heard(&self, provider: &'static str, found: Option<Vec<Value>>, now: i64) {
        let mut feeds = self.feeds.lock().unwrap();
        let feed = feeds.entry(provider).or_default();
        if found.as_ref().is_none_or(Vec::is_empty) {
            // Unless forgotten meanwhile, which already made it due.
            feed.due = feed.due.min(now + RETRY_SECONDS);
        }
        if let Some(found) = found {
            feed.limits = found;
        }
    }
    /// A window that has reset says nothing about now.
    pub fn current(&self) -> Vec<Value> {
        let now = crate::time_util::now();
        let feeds = self.feeds.lock().unwrap();
        let mut found = Vec::new();
        for (provider, _) in COLORS {
            for limit in feeds.get(provider).map_or(&[][..], |f| &f.limits) {
                // After two missed polls do not keep showing a long-lived but stale Google quota.
                if provider == "antigravity"
                    && limit["seen_at"]
                        .as_i64()
                        .is_none_or(|at| at / 1000 <= now - 2 * POLL_SECONDS)
                {
                    continue;
                }
                let mut limit = limit.clone();
                if let Some(windows) = limit["windows"].as_array_mut() {
                    windows.retain(|w| w["resets_at"].as_i64().is_some_and(|at| at > now));
                }
                if limit["windows"].as_array().is_some_and(|w| !w.is_empty()) {
                    found.push(limit);
                }
            }
        }
        found
    }
}

/// Empty when the answer has no limits, as with an API key. `None` keeps what was last known.
async fn claude(a: &crate::App) -> Option<Vec<Value>> {
    let answer = providers::claude_control(a, CLAUDE_ASK).await?;
    let usage = answer["response"]["response"]
        .as_object()
        .map(|usage| usage.get("rate_limits").cloned().unwrap_or_default())?;
    Some(claude_limits(&usage, crate::time_util::now()))
}
fn limit(provider: &str, id: String, name: String, now: i64, windows: Vec<Value>) -> Option<Value> {
    (!windows.is_empty()).then(
        || json!({"provider":provider,"id":id,"name":name,"seen_at":now * 1000,"windows":windows}),
    )
}
/// A window nobody has started yet has no reset time, and would reset a full span from now.
fn window(used: f64, minutes: i64, resets_at: Option<i64>, now: i64) -> Value {
    json!({
        "used_percent": used.clamp(0.0, 100.0),
        "window_minutes": minutes,
        "resets_at": resets_at.unwrap_or(now + minutes * 60),
    })
}
fn claude_window(value: &Value, minutes: i64, now: i64) -> Option<Value> {
    let at = value["resets_at"].as_str().and_then(usage::millis);
    Some(window(
        value["utilization"].as_f64()?,
        minutes,
        at.map(|at| at / 1000),
        now,
    ))
}
fn claude_limits(usage: &Value, now: i64) -> Vec<Value> {
    let main = [("five_hour", FIVE_HOURS), ("seven_day", WEEK)]
        .iter()
        .filter_map(|(key, minutes)| claude_window(&usage[*key], *minutes, now))
        .collect();
    let mut found: Vec<Value> = limit("claude", "claude".into(), "Claude".into(), now, main)
        .into_iter()
        .collect();
    let model = |name: &str, window: Option<Value>| {
        limit(
            "claude",
            format!("claude:{name}"),
            format!("Claude {name}"),
            now,
            window.into_iter().collect(),
        )
    };
    // The newer list of model limits replaces the two flat fields. All of them are weekly so far.
    // `is_active` isn't whether it counts: Claude Code 2.1.325 says false for a Fable week that
    // is counting all the same.
    let scoped: Vec<&Value> = usage["limits"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter(|l| l["scope"]["model"].is_object())
        .collect();
    if scoped.is_empty() {
        for (key, name) in [("seven_day_opus", "Opus"), ("seven_day_sonnet", "Sonnet")] {
            found.extend(model(name, claude_window(&usage[key], WEEK, now)));
        }
    }
    for entry in scoped {
        let scope = &entry["scope"]["model"];
        let name = scope["display_name"].as_str().or(scope["id"].as_str());
        let at = entry["resets_at"].as_str().and_then(usage::millis);
        if let (Some(name), Some(used)) = (name, entry["percent"].as_f64()) {
            found.extend(model(
                name,
                Some(window(used, WEEK, at.map(|at| at / 1000), now)),
            ));
        }
    }
    found
}

/// Its schema is marked unstable, so a change costs the numbers and nothing else.
async fn codex(a: &crate::App, probes: &providers::Probes) -> Option<Vec<Value>> {
    let answer = {
        let _one = probes.codex.lock().await;
        providers::codex_control(a, CODEX_ASK).await?
    };
    Some(codex_limits(&answer["result"], crate::time_util::now()))
}
fn codex_windows(rate: &Value, now: i64) -> Vec<Value> {
    ["primary", "secondary"]
        .iter()
        .filter_map(|key| {
            let value = &rate[*key];
            Some(window(
                value["usedPercent"].as_f64()?,
                value["windowDurationMins"].as_i64()?,
                value["resetsAt"].as_i64(),
                now,
            ))
        })
        .collect()
}
fn codex_limits(usage: &Value, now: i64) -> Vec<Value> {
    let main = codex_windows(&usage["rateLimitsByLimitId"]["codex"], now);
    let mut found: Vec<Value> = limit("codex", "codex".into(), "Codex".into(), now, main)
        .into_iter()
        .collect();
    for (id, extra) in usage["rateLimitsByLimitId"]
        .as_object()
        .into_iter()
        .flatten()
    {
        if id != "codex" {
            let name = extra["limitName"].as_str().unwrap_or(id);
            found.extend(limit(
                "codex",
                format!("codex:{name}"),
                name.to_owned(),
                now,
                codex_windows(extra, now),
            ));
        }
    }
    found
}

/// Minimum `agy` release providing the standalone `usage` subcommand (`agy usage --json`).
/// Earlier `--print /usage` invocations launch a system browser OAuth flow when signed out.
const ANTIGRAVITY_USAGE_MIN: [u64; 3] = [1, 5, 22];

fn antigravity_usage_args(version: &[u64], null_log: &'static str) -> Option<[&'static str; 4]> {
    (version >= ANTIGRAVITY_USAGE_MIN.as_slice()).then_some([
        "--log-file",
        null_log,
        "usage",
        "--json",
    ])
}

/// Only the CLI may access the selected account. Run its standalone read-only `usage` subcommand,
/// never `--print /usage` (which opens a browser when signed out), scrape credentials, call an
/// internal endpoint, or fall back to a text prompt.
async fn antigravity(a: &App) -> Option<Vec<Value>> {
    antigravity_with(|| providers::antigravity_command(a)).await
}

async fn antigravity_with(
    mut make_cli: impl FnMut() -> tokio::process::Command,
) -> Option<Vec<Value>> {
    use std::process::Stdio;
    use tokio::io::AsyncReadExt;

    async fn run(
        mut cli: tokio::process::Command,
        args: &[&str],
        cap: usize,
        seconds: u64,
    ) -> Option<Vec<u8>> {
        tokio::time::timeout(Duration::from_secs(seconds), async {
            let mut child = cli
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .ok()?;
            let mut output = Vec::new();
            child
                .stdout
                .take()?
                .take((cap + 1) as u64)
                .read_to_end(&mut output)
                .await
                .ok()?;
            if output.len() > cap || !child.wait().await.ok()?.success() {
                return None;
            }
            Some(output)
        })
        .await
        .ok()?
    }

    let version = run(make_cli(), &["--version"], 4096, 5).await?;
    let version = crate::cli_setup::cli_version(std::str::from_utf8(&version).ok()?)?;
    let null_log = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let usage_args = antigravity_usage_args(&version, null_log)?;
    let output = run(make_cli(), &usage_args, 128 * 1024, 15).await?;
    antigravity_limits(
        &serde_json::from_slice(&output).ok()?,
        crate::time_util::now(),
    )
}

/// Verified command results contain buckets grouped by pool, not one account-wide balance.
fn antigravity_limits(answer: &Value, now: i64) -> Option<Vec<Value>> {
    if answer["status"] != "SUCCESS"
        || answer["num_turns"] != 0
        || answer["usage"]["total_tokens"] != 0
    {
        return None;
    }
    let groups = answer.pointer("/command/data/groups")?.as_array()?;
    let mut found: Vec<Value> = Vec::new();
    for group in groups.iter().take(12) {
        let mut windows = Vec::new();
        let mut pool = None;
        for bucket in group["buckets"].as_array().into_iter().flatten().take(12) {
            if bucket["disabled"] == true {
                continue;
            }
            let id = bucket["id"].as_str().unwrap_or("");
            let minutes = match bucket["window"].as_str().unwrap_or("") {
                "weekly" | "week" | "7d" => WEEK,
                "5h" | "five_hour" => FIVE_HOURS,
                _ if id.ends_with("-weekly") => WEEK,
                _ if id.ends_with("-5h") => FIVE_HOURS,
                _ => continue,
            };
            let Some(left) = bucket["remaining_fraction"]
                .as_f64()
                .filter(|p| (0.0..=1.0).contains(p))
            else {
                continue;
            };
            let reset = bucket["reset_time"]
                .as_str()
                .and_then(usage::millis)
                .map(|at| at / 1000)
                .or_else(|| bucket["reset_time"].as_i64());
            let Some(reset) = reset.filter(|at| *at > now && *at <= now + 2 * WEEK * 60) else {
                continue;
            };
            if windows
                .iter()
                .any(|w: &Value| w["window_minutes"] == minutes)
            {
                continue;
            }
            pool = pool.or_else(|| {
                id.strip_suffix("-weekly")
                    .or_else(|| id.strip_suffix("-5h"))
            });
            windows.push(window((1.0 - left) * 100.0, minutes, Some(reset), now));
        }
        windows.sort_by_key(|w| w["window_minutes"].as_i64());
        let name = match pool {
            Some("gemini") => "Antigravity · Gemini".into(),
            Some("3p") => "Antigravity · Claude / GPT".into(),
            _ => format!("Antigravity · {}", found.len() + 1),
        };
        if let Some(limit) = limit(
            "antigravity",
            format!("antigravity:{}", found.len()),
            name,
            now,
            windows,
        ) {
            found.push(limit);
        }
    }
    Some(found)
}

fn span(minutes: i64) -> String {
    match minutes {
        WEEK => "每周".into(),
        1440 => "每天".into(),
        _ => format!("{} 小时", minutes / 60),
    }
}
fn countdown(seconds: i64) -> String {
    let minutes = (seconds + 59) / 60;
    if minutes < 60 {
        format!("{minutes} 分钟后重置")
    } else if minutes < 1440 {
        format!("{} 小时 {} 分后重置", minutes / 60, minutes % 60)
    } else {
        format!("{} 天 {} 小时后重置", minutes / 1440, minutes % 1440 / 60)
    }
}
/// The clients only draw this, so the wording lives in one place and stays out of the
/// ASCII-only Windows scripts.
fn board(limits: &[Value], now: i64) -> Value {
    let row = |window: &Value| {
        let minutes = window["window_minutes"].as_i64().unwrap_or(0);
        let left = (100.0 - window["used_percent"].as_f64().unwrap_or(0.0)).round() as i64;
        let reset = countdown(window["resets_at"].as_i64().unwrap_or(now) - now);
        json!({"label":span(minutes),"minutes":minutes,"left":left,"reset":reset})
    };
    let groups: Vec<Value> = limits
        .iter()
        .map(|limit| {
            let rows: Vec<Value> = limit["windows"]
                .as_array()
                .map_or(&[][..], Vec::as_slice)
                .iter()
                .map(row)
                .collect();
            let color = COLORS.iter().find(|(id, _)| limit["provider"] == *id).map(|(_, color)| color);
            json!({"id":limit["id"],"provider":limit["provider"],"color":color,"name":limit["name"],"rows":rows})
        })
        .collect();
    // Known limit: each provider's lowest account-wide window. Pick by run-out time at the current
    // pace if a nearly full window that resets soon keeps stealing the ring.
    let mut bars: Vec<Value> = groups
        .iter()
        .filter(|group| group["id"] == group["provider"])
        .filter_map(|group| {
            let rows = group["rows"].as_array()?;
            let row = rows.iter().min_by_key(|row| row["left"].as_i64())?;
            let tip = format!(
                "{} {}：剩 {}%",
                group["name"].as_str().unwrap_or(""),
                row["label"].as_str().unwrap_or(""),
                row["left"]
            );
            Some(json!({"provider":group["provider"],"color":group["color"],"left":row["left"],"tip":tip}))
        })
        .collect();
    if let Some((group, row)) = groups
        .iter()
        .filter(|g| g["provider"] == "antigravity")
        .flat_map(|g| {
            g["rows"]
                .as_array()
                .into_iter()
                .flatten()
                .map(move |row| (g, row))
        })
        .min_by_key(|(_, row)| row["left"].as_i64())
    {
        let tip = format!(
            "{} {}：剩 {}%",
            group["name"].as_str().unwrap_or("Antigravity"),
            row["label"].as_str().unwrap_or(""),
            row["left"]
        );
        bars.push(
            json!({"provider":"antigravity","color":group["color"],"left":row["left"],"tip":tip}),
        );
    }
    json!({
        "empty": "还没读到限额，登录支持的 CLI 后会显示",
        "bars": bars,
        "groups": groups,
    })
}
/// The board for this computer's CLIs, or with `?computer=` another desktop's (work computers),
/// in each provider's colour.
pub async fn route(State(a): State<App>, Query(on): Query<providers::On>) -> ApiResult {
    let limits = match &on.computer {
        None => checked(&a).await,
        Some(computer) => {
            let ask = hooks::Ask {
                wait: Duration::from_secs(15),
                ..hooks::Ask::new(json!({"method":"GET","path":"/api/usage/limits/here"}))
            };
            let (_, mut there) = a.hooks.execution().ask(&a, computer, ask).await?;
            serde_json::from_value(there["limits"].take()).unwrap_or_default()
        }
    };
    Ok(Json(board(&limits, crate::time_util::now())))
}
pub async fn here(State(a): State<App>) -> ApiResult {
    Ok(Json(json!({"limits": checked(&a).await})))
}
/// A check this look started (the first, or one after a sign-in) is worth a short wait rather
/// than drawing the old answer for another minute.
async fn checked(a: &App) -> Vec<Value> {
    let mut checks = a.limits.refresh(a);
    checks.extend(a.limits.refresh_antigravity(a));
    let _ = tokio::time::timeout(
        Duration::from_secs(10),
        futures_util::future::join_all(checks),
    )
    .await;
    a.limits.current()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_790_000_000;

    #[test]
    fn claude_reads_windows_and_model_limits() {
        let usage = json!({
            "five_hour": {"utilization": 36.0, "resets_at": "2026-11-02T05:00:00.397452+00:00"},
            "seven_day": {"utilization": 0.0, "resets_at": null},
            "seven_day_opus": {"utilization": 90.0, "resets_at": null},
            "limits": [
                {"percent": 12.0, "is_active": true, "scope": {"model": {"display_name": "Sonnet"}}},
                {"percent": 27.0, "is_active": false, "scope": {"model": {"id": null, "display_name": "Fable"}}},
                {"percent": 50.0, "kind": "account"},
            ],
        });
        let found = claude_limits(&usage, NOW);
        assert_eq!(found.len(), 3);
        assert_eq!(found[0]["id"], "claude");
        let windows = found[0]["windows"].as_array().unwrap();
        assert_eq!(windows[0]["window_minutes"], FIVE_HOURS);
        assert_eq!(windows[0]["resets_at"], 1_793_595_600);
        assert_eq!(windows[1]["resets_at"], NOW + WEEK * 60);
        assert_eq!(found[1]["name"], "Claude Sonnet");
        assert_eq!(found[2]["id"], "claude:Fable");
        assert_eq!(found[2]["windows"][0]["used_percent"], 27.0);

        let flat = claude_limits(&json!({"seven_day_opus": {"utilization": 90.0}}), NOW);
        assert_eq!(flat[0]["name"], "Claude Opus");
        assert!(claude_limits(&json!({}), NOW).is_empty());
    }
    #[test]
    fn codex_reads_windows_and_model_limits() {
        let usage = json!({"rateLimitsByLimitId": {
            "codex": {
                "primary": {"usedPercent": 150, "windowDurationMins": 300, "resetsAt": NOW + 60},
                "secondary": null,
            },
            "codex_spark": {
                "limitName": "GPT-5.3-Codex-Spark",
                "primary": {"usedPercent": 1, "windowDurationMins": WEEK},
            },
        }});
        let found = codex_limits(&usage, NOW);
        assert_eq!(found[0]["id"], "codex");
        assert_eq!(found[0]["windows"][0]["used_percent"], 100.0);
        assert_eq!(found[0]["windows"].as_array().unwrap().len(), 1);
        assert_eq!(found[1]["id"], "codex:GPT-5.3-Codex-Spark");
        assert_eq!(found[1]["windows"][0]["window_minutes"], WEEK);
        assert!(codex_limits(&Value::Null, NOW).is_empty());
    }
    #[test]
    fn each_provider_gets_its_lowest_account_wide_window_in_its_colour() {
        let limits = [
            limit(
                "claude",
                "claude".into(),
                "Claude".into(),
                NOW,
                vec![
                    window(36.0, FIVE_HOURS, Some(NOW + 7_200), NOW),
                    window(80.4, WEEK, Some(NOW + 200_000), NOW),
                ],
            ),
            limit(
                "claude",
                "claude:Opus".into(),
                "Claude Opus".into(),
                NOW,
                vec![window(99.0, WEEK, Some(NOW + 100), NOW)],
            ),
            limit(
                "codex",
                "codex".into(),
                "Codex".into(),
                NOW,
                vec![window(10.0, FIVE_HOURS, Some(NOW + 3_599), NOW)],
            ),
        ]
        .map(Option::unwrap);
        let board = board(&limits, NOW);
        assert_eq!(
            board["bars"],
            json!([
                {"provider":"claude","color":"#D97757","left":20,"tip":"Claude 每周：剩 20%"},
                {"provider":"codex","color":"#10A37F","left":90,"tip":"Codex 5 小时：剩 90%"},
            ])
        );
        assert_eq!(board["groups"][1]["color"], "#D97757");
        assert_eq!(board["groups"][0]["rows"][0]["reset"], "2 小时 0 分后重置");
        assert_eq!(board["groups"][0]["rows"][0]["minutes"], FIVE_HOURS);
        assert_eq!(board["groups"][0]["rows"][1]["minutes"], WEEK);
        assert_eq!(board["groups"][0]["rows"][1]["reset"], "2 天 7 小时后重置");
        assert_eq!(board["groups"][1]["rows"][0]["reset"], "2 分钟后重置");
        assert_eq!(board["groups"][2]["rows"][0]["reset"], "1 小时 0 分后重置");
    }
    #[test]
    fn a_failed_check_or_a_sign_in_makes_it_due_soon() {
        let limits = Limits::default();
        let due = |l: &Limits| l.feeds.lock().unwrap()["codex"].due;
        limits.feeds.lock().unwrap().entry("codex").or_default().due = NOW + POLL_SECONDS;
        limits.heard("codex", Some(vec![json!({"id":"codex"})]), NOW);
        assert_eq!(due(&limits), NOW + POLL_SECONDS);
        limits.heard("codex", None, NOW);
        assert_eq!(due(&limits), NOW + RETRY_SECONDS);
        assert_eq!(limits.feeds.lock().unwrap()["codex"].limits.len(), 1);
        limits.heard("codex", Some(Vec::new()), NOW);
        assert_eq!(due(&limits), NOW + RETRY_SECONDS);
        limits.forget();
        assert_eq!(due(&limits), 0);
        limits.heard("codex", None, NOW);
        assert_eq!(due(&limits), 0);
    }
    #[test]
    fn nothing_known_still_says_so() {
        let board = board(&[], NOW);
        assert!(board["bars"] == json!([]) && board["groups"] == json!([]));
        assert!(board["empty"].as_str().unwrap().contains("登录"));
    }
    #[test]
    fn a_window_that_has_reset_is_dropped() {
        let limits = Limits::default();
        let now = crate::time_util::now();
        limits
            .feeds
            .lock()
            .unwrap()
            .entry("codex")
            .or_default()
            .limits = codex_limits(
            &json!({"rateLimitsByLimitId": {"codex": {
                "primary": {"usedPercent": 1, "windowDurationMins": 300, "resetsAt": now - 1},
            }}}),
            now,
        );
        assert!(limits.current().is_empty());
    }
}

#[cfg(test)]
mod antigravity_tests {
    use super::*;

    fn reply(now: i64) -> Value {
        // Shape observed from the headless CLI, reported upstream on issue #1801.
        json!({"status":"SUCCESS","num_turns":0,"usage":{"total_tokens":0},
        "command":{"data":{"groups":[
            {"buckets":[
                {"id":"gemini-5h","window":"5h","remaining_fraction":0.54,"reset_time":now + 7200},
                {"id":"gemini-weekly","window":"weekly","remaining_fraction":0.23,"reset_time":now + 240000},
                {"id":"gemini-5h","window":"5h","remaining_fraction":0.88,"reset_time":now + 7200}
            ]},
            {"buckets":[
                {"id":"3p-5h","window":"5h","remaining_fraction":0.12,"reset_time":now + 1800},
                {"id":"3p-weekly","remaining_fraction":0,"disabled":true,"reset_time":now + 604800}
            ]},
            {"buckets":[{"id":"invalid-5h","remaining_fraction":1.2,"reset_time":now+7200}]}
        ]}}})
    }

    #[test]
    fn antigravity_has_separate_pools_and_uses_the_strictest_window_for_the_sidebar() {
        let now = crate::time_util::now();
        let limits = antigravity_limits(&reply(now), now).unwrap();
        assert_eq!(limits.len(), 2);
        let data = board(&limits, now);
        assert_eq!(data["bars"][0]["provider"], "antigravity");
        assert_eq!(data["bars"][0]["left"], 12);
        assert_eq!(data["groups"][0]["rows"][0]["left"], 54);
        assert_eq!(data["groups"][0]["rows"][1]["left"], 23);
        assert_eq!(data["groups"][1]["rows"].as_array().unwrap().len(), 1);

        let feed = Limits::default();
        feed.feeds
            .lock()
            .unwrap()
            .entry("antigravity")
            .or_default()
            .limits = limits;
        assert_eq!(feed.current().len(), 2);
        feed.feeds
            .lock()
            .unwrap()
            .entry("antigravity")
            .or_default()
            .limits =
            antigravity_limits(&reply(now - 2 * POLL_SECONDS), now - 2 * POLL_SECONDS).unwrap();
        assert!(feed.current().is_empty());
    }

    #[test]
    fn antigravity_distinguishes_read_errors_from_no_subscription_and_zero_remaining() {
        let now = crate::time_util::now();
        let mut output = reply(now);
        output["command"]["data"]["groups"][0]["buckets"][0]["remaining_fraction"] = json!(0);
        let limits = antigravity_limits(&output, now).unwrap();
        assert_eq!(board(&limits, now)["groups"][0]["rows"][0]["left"], 0);
        output["command"]["data"]["groups"] = json!([]);
        assert_eq!(antigravity_limits(&output, now), Some(Vec::new()));
        output["num_turns"] = json!(1);
        assert_eq!(antigravity_limits(&output, now), None);
        assert_eq!(
            antigravity_limits(&json!({"quota":{"remaining_fraction":0.8}}), now),
            None
        );
    }

    #[test]
    fn antigravity_usage_requires_standalone_subcommand_and_never_uses_print_mode() {
        for old in [&[1, 1, 11][..], &[1, 5, 21][..]] {
            assert_eq!(antigravity_usage_args(old, "/dev/null"), None);
        }
        for current in [&[1, 5, 22][..], &[1, 6, 4][..], &[2, 0, 0][..]] {
            let args = antigravity_usage_args(current, "/dev/null").unwrap();
            assert_eq!(args, ["--log-file", "/dev/null", "usage", "--json"]);
            assert!(!args.iter().any(|arg| *arg == "--print" || *arg == "/usage"));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn antigravity_polls_usage_subcommand_without_print_fallback() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let log = root.path().join("calls.log");
        let mode = root.path().join("mode");
        let agy = root.path().join("agy");
        let now = crate::time_util::now();
        let payload = reply(now).to_string();
        std::fs::write(
            &agy,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nfor arg in \"$@\"; do\n  case \"$arg\" in\n    --print|--prompt*|/usage) exit 99 ;;\n  esac\ndone\ncase \"$1\" in\n  --version)\n    cat '{}'\n    exit 0\n    ;;\n  --log-file)\n    if [ \"$3\" = \"usage\" ] && [ \"$4\" = \"--json\" ]; then\n      if grep -q signed-out '{}'; then\n        echo 'Error: Please sign in to view account usage.' >&2\n        exit 1\n      fi\n      printf '%s\\n' '{}'\n      exit 0\n    fi\n    ;;\nesac\nexit 2\n",
                log.display(),
                mode.display(),
                mode.display(),
                payload
            ),
        )
        .unwrap();
        std::fs::set_permissions(&agy, std::fs::Permissions::from_mode(0o700)).unwrap();
        let make_cli = || tokio::process::Command::new(&agy);

        // Releases before 1.5.22 stop after `--version` instead of running `--print /usage`.
        std::fs::write(&mode, "agy version 1.5.21\n").unwrap();
        assert_eq!(antigravity_with(make_cli).await, None);
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "--version\n");

        // Signed-out >= 1.5.22 exits non-zero from `usage --json` without opening a browser.
        std::fs::write(&log, "").unwrap();
        std::fs::write(&mode, "agy version 1.6.4 signed-out\n").unwrap();
        assert_eq!(antigravity_with(make_cli).await, None);
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "--version\n--log-file /dev/null usage --json\n"
        );

        // Signed-in >= 1.5.22 parses quota pools from `usage --json`.
        std::fs::write(&log, "").unwrap();
        std::fs::write(&mode, "agy version 1.6.4\n").unwrap();
        let limits = antigravity_with(make_cli).await.unwrap();
        assert_eq!(limits.len(), 2);
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "--version\n--log-file /dev/null usage --json\n"
        );
    }
}
