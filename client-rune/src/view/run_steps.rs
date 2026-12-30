//! What a run did, under its reply: each file it read or changed, command it ran, connector it
//! called, question it asked, approval it waited on, Bot it handed work to and file it sent, one
//! short line each (presentation::web_rules::run_steps). They open under the run's time and
//! step count (conversation::task_summary_indexed). Only the latest step is previewed while live.
use super::*;
use genmubot_client_core::i18n::{t, t_server};

fn friendly_basename(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    // A last word like "+3" or "+3/-2" counts files or lines. Any other space is in the name.
    let counts = |word: &str| {
        word.strip_prefix('+').is_some_and(|n| {
            n.starts_with(|c: char| c.is_ascii_digit())
                && n.chars().all(|c| c.is_ascii_digit() || "/+-".contains(c))
        })
    };
    let path_part = match trimmed.rsplit_once(' ') {
        Some((path, last)) if counts(last) => path,
        _ => trimmed,
    };
    let name = path_part.rsplit(['/', '\\']).next().unwrap_or(path_part);
    (!name.is_empty() && !name.starts_with("…")).then_some(name)
}

fn friendly_connector(raw: &str) -> Option<&str> {
    let token = raw.split_whitespace().next()?;
    (!token.is_empty() && !token.starts_with('/')).then_some(token)
}

const MULTI_WORD_CLIS: &[&str] = &[
    "cargo",
    "git",
    "npm",
    "pnpm",
    "yarn",
    "bun",
    "npx",
    "python",
    "python3",
    "uv",
    "pip",
    "pip3",
    "go",
    "docker",
    "kubectl",
    "make",
    "just",
    "gh",
    "brew",
    "rustup",
    "pytest",
    "node",
    "deno",
    "ruby",
    "bundle",
    "gradle",
    "mvn",
    "dotnet",
    "swift",
    "xcodebuild",
];

fn is_ascii_cli_token(token: &str) -> bool {
    let mut bytes = token.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    first.is_ascii_alphanumeric()
        && token.len() <= 28
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'+'))
}

fn strip_outer_quotes(text: &str) -> &str {
    let trimmed = text.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    }
}

fn friendly_command(raw: &str) -> Option<String> {
    let first_line = raw.lines().map(str::trim).find(|l| !l.is_empty())?;
    for segment in first_line.split("&&").flat_map(|s| s.split(';')) {
        let seg = segment.split('|').next().unwrap_or(segment).trim();
        if seg.is_empty() {
            continue;
        }
        let mut tokens = seg.split_whitespace().peekable();
        while let Some(&tok) = tokens.peek() {
            let is_env = tok.contains('=')
                && !tok.starts_with('-')
                && tok.split_once('=').is_some_and(|(k, _)| {
                    !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                });
            if is_env || matches!(tok, "sudo" | "env" | "nohup" | "time") {
                tokens.next();
            } else {
                break;
            }
        }
        let Some(raw_prog) = tokens.next() else {
            continue;
        };
        let prog = raw_prog.rsplit(['/', '\\']).next().unwrap_or(raw_prog);
        if matches!(prog, "cd" | "export" | "set" | "unset" | "true" | "echo") {
            continue;
        }
        if matches!(prog, "sh" | "bash" | "zsh") {
            let rest: Vec<&str> = tokens.clone().collect();
            if let Some(pos) = rest.iter().position(|t| matches!(*t, "-c" | "-lc")) {
                let inner = rest[pos + 1..].join(" ");
                let unquoted = strip_outer_quotes(&inner);
                if unquoted != raw {
                    return friendly_command(unquoted);
                }
            }
        }
        if !is_ascii_cli_token(prog) {
            return None;
        }
        let lower = prog.to_ascii_lowercase();
        if MULTI_WORD_CLIS.contains(&lower.as_str())
            && let Some(sub) = tokens.find(|t| !t.starts_with('-'))
        {
            let sub_base = sub.rsplit(['/', '\\']).next().unwrap_or(sub);
            if is_ascii_cli_token(sub_base) && sub_base.len() <= 22 {
                return Some(format!("{prog} {sub_base}"));
            }
        }
        return Some(prog.to_owned());
    }
    None
}

fn friendly_search(raw: &str) -> Option<String> {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(36).collect();
    Some(if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    })
}

fn friendly_error_reason(raw: &str) -> Option<String> {
    let line = raw.lines().map(str::trim).find(|line| {
        !line.is_empty()
            && !line.starts_with("Traceback (most recent call last)")
            && !line.starts_with("at ")
            && !line.chars().all(|c| matches!(c, '-' | '=' | '^' | '~'))
    })?;
    let collapsed = line.split_whitespace().collect::<Vec<_>>().join(" ");
    let cleaned = collapsed
        .strip_prefix("Error: ")
        .or_else(|| collapsed.strip_prefix("error: "))
        .unwrap_or(&collapsed)
        .trim();
    if cleaned.is_empty() {
        return None;
    }
    // Refusals the server words for the Bot, which must carry on from them.
    for (opening, reason) in [
        (
            "这个 Bot 是只读权限",
            "当前文件权限不允许这一步，所以没有做。",
        ),
        ("用户没有允许这一步", "这一步没有获准，所以没有做。"),
        ("权限卡片等了", "没人回答，已过期"),
    ] {
        if cleaned.starts_with(opening) {
            return Some(tr(reason));
        }
    }
    let known = t_server(cleaned);
    if known != cleaned {
        return Some(known);
    }
    let mut chars = cleaned.chars();
    let head: String = chars.by_ref().take(72).collect();
    Some(if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    })
}

#[derive(Clone, Copy)]
enum StepView {
    Plain,
    Preview,
    // Steps without a correlation ID do not have a details disclosure.
    Developer(Option<bool>),
}

fn said_for(step: &Value, view: StepView) -> String {
    let mut raw = step["text"].as_str().unwrap_or("");
    if matches!(view, StepView::Preview) {
        raw = raw
            .rsplit(['\n', '\r'])
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("");
    }
    let what = [raw];
    if matches!(view, StepView::Plain) {
        return match step["kind"].as_str().unwrap_or("") {
            "read" => match friendly_basename(raw) {
                Some(name) => t("查看 {0}", &[name]),
                None => tr("查看资料"),
            },
            "edit" => match friendly_basename(raw) {
                Some(name) => t("更新 {0}", &[name]),
                None => tr("更新文件"),
            },
            "command" => match friendly_command(raw) {
                Some(cmd) => format!("{}\u{2003}{cmd}", tr("运行脚本或命令")),
                None => tr("运行脚本或命令"),
            },
            "search" => match friendly_search(raw) {
                Some(query) => t("搜索 {0}", &[&query]),
                None => tr("检索内容"),
            },
            "web" => match step["tool"].as_str() {
                Some("browser_screenshot") => t("查看网页画面 {0}", &what),
                Some("browser_read") => t("读取网页内容 {0}", &what),
                Some("browser_click") => t("点击网页元素 {0}", &what),
                Some("browser_type") => t("在网页中输入 {0}", &what),
                _ => t("打开网页 {0}", &what),
            },
            "subtask" => tr("处理子任务"),
            "connector" => match friendly_connector(raw) {
                Some(name) => t("调用 {0}", &[name]),
                None => tr("调用连接应用"),
            },
            "ask" => t("向你提问：{0}", &what),
            "approval" => match friendly_connector(raw) {
                Some(name) => t("请求批准 {0}", &[name]),
                None => tr("请求你的批准"),
            },
            "delegate" => t("交给 {0}", &what),
            "file" => t("发送文件 {0}", &what),
            "picture" => tr("画图"),
            _ => tr("调用内置能力"),
        }
        .trim()
        .to_owned();
    }
    match step["kind"].as_str().unwrap_or("") {
        "read" => t("读取 {0}", &what),
        "edit" => t("修改 {0}", &what),
        "command" => t("运行 {0}", &what),
        "search" => t("搜索 {0}", &what),
        "web" => match step["tool"].as_str() {
            Some("browser_screenshot") => t("查看网页画面 {0}", &what),
            Some("browser_read") => t("读取网页内容 {0}", &what),
            Some("browser_click") => t("点击网页元素 {0}", &what),
            Some("browser_type") => t("在网页中输入 {0}", &what),
            _ => t("打开网页 {0}", &what),
        },
        "subtask" => t("分派子任务 {0}", &what),
        "connector" => t("调用 {0}", &what),
        "ask" => t("向你提问：{0}", &what),
        "approval" => t("请求批准 {0}", &what),
        "delegate" => t("交给 {0}", &what),
        "file" => t("发送文件 {0}", &what),
        "picture" => t("画图 {0}", &what),
        _ => t("使用工具 {0}", &what),
    }
    .trim()
    .to_owned()
}

/// One concise, plain-language label for the latest active step while live steps stay folded in
/// non-developer mode.
pub(super) fn live_activity(steps: &[Value]) -> Option<String> {
    let current = steps
        .iter()
        .rev()
        .find(|step| step["status"] == "running")?;
    let label = said_for(current, StepView::Plain);
    (!label.is_empty()).then_some(label)
}

fn why_for(step: &Value, developer: bool) -> Option<String> {
    let error = step["error"].as_str()?;
    Some(if step["kind"] == "approval" {
        tr(match error {
            "rejected" => "已拒绝",
            "expired" => "已过期",
            "cancelled" => "已取消",
            _ => "失败",
        })
    } else if developer {
        t_server(error)
    } else {
        match friendly_error_reason(error) {
            Some(reason) => format!("{}：{reason}", tr("这一步执行未成功")),
            None => tr("这一步执行未成功"),
        }
    })
}

fn step_row(k: &Kit, key: String, step: &Value, live: bool, view: StepView) -> El {
    let failed = step["status"] == "failed";
    let mark = match step["status"].as_str() {
        Some("done") => rune::icon(&icons::CHECK, 14.0)
            .color(k.c.icon_base)
            .a11y_hidden(),
        Some("failed") => rune::icon(&icons::CIRCLE_ALERT, 14.0)
            .color(k.c.danger.fg)
            .a11y_hidden(),
        _ if live => super::parts::spinner(k, 12.0),
        // A run that ended without hearing back from the call.
        _ => super::check_mark(k, false),
    };
    let line = said_for(step, view);
    let title = text(line.clone())
        .font(font(k, 13.0, 400.0))
        .color(if failed { k.c.text_base } else { k.c.text_weak })
        .min_w(0.0);
    let preview = matches!(view, StepView::Preview);
    let mut words = col().min_w(0.0).grow(1.0).gap(2.0).child(if preview {
        title.max_lines(1).truncate()
    } else {
        title.max_lines(2).wrap_anywhere()
    });
    let error = (failed && !preview)
        .then(|| why_for(step, !matches!(view, StepView::Plain)))
        .flatten();
    if let Some(error) = &error {
        let reason = text(error.clone())
            .font(font(k, 12.0, 400.0))
            .color(k.c.danger.fg)
            .min_w(0.0)
            .wrap_anywhere();
        // Only a row that opens to the whole text may cut it.
        words = words.child(if matches!(view, StepView::Developer(Some(_))) {
            reason.max_lines(2)
        } else {
            reason
        });
    }
    let label = match &error {
        Some(error) => format!("{line}, {}, {error}", tr("失败")),
        None if failed => format!("{line}, {}", tr("失败")),
        None => line,
    };
    let mut item = row()
        .key(key)
        .label(label)
        .gap(8.0)
        .min_w(0.0)
        .child(el().size(16.0, 18.0).center().child(mark))
        .child(words);
    if let StepView::Developer(Some(opened)) = view {
        item = super::icon_key::keeps_typing(item, super::quota::PHONE)
            .role("button")
            .expanded(opened)
            .focusable(true)
            .px(4.0)
            .py(2.0)
            .radius(crate::theme::radius::XS)
            .hover(crate::theme::hover_fill(k))
            .focus_halo(k, crate::theme::radius::XS)
            .child(
                el().size(16.0, 18.0)
                    .center()
                    .child(disclosure_chevron(k, opened)),
            );
    } else if !preview {
        item = item.role("listitem");
    }
    item
}

/// The index changes only when another step arrives. Status and clock ticks update in place.
pub(super) fn latest(s: &State, k: &Kit, task: &str, steps: &[Value]) -> Option<El> {
    let step = steps.last()?;
    let key = format!("run-steps-{task}-{}", steps.len() - 1);
    let line = step_row(k, key, step, true, StepView::Preview).grow(1.0);
    if s.motion.reduced_motion() {
        // An implicit transition would fade old steps over the new one during bursts.
        return Some(line.transition(rune::Transition::none()));
    }
    Some(
        line.transition(rune::Transition::asymmetric(
            rune::Transition::offset(0.0, 8.0).combined(rune::Transition::opacity()),
            rune::Transition::none(),
        ))
        .transition_motion(
            rune::Curve::tween(0.14, rune::Easing::EASE_OUT),
            rune::Anim::INSTANT,
        ),
    )
}

fn steps_endpoint(bot: &str, task: &str) -> String {
    use crate::composition::encode;
    format!("/bots/{}/turns/{}/steps", encode(bot), encode(task))
}

fn request_steps(s: &mut State, path: &str) {
    if !s.ready {
        return;
    }
    if !s.panel_cache.get(path).is_some_and(Value::is_null) {
        s.panel_cache.insert(path.to_owned(), Value::Null);
        s.dispatch(Action::ReadPanel(path.to_owned()));
    }
}

fn mono_box(k: &Kit, content: &str, color: Color, max_h: f32) -> El {
    let inner = col()
        .w_full()
        .min_w(0.0)
        .max_h(max_h)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .px(8.0)
        .py(6.0)
        .child(
            text(content.to_owned())
                .font(super::code_block::mono(k))
                .color(color)
                .wrap_anywhere()
                .selectable(true),
        );
    el().w_full()
        .min_w(0.0)
        .radius(crate::theme::radius::SM)
        .clip_rounded(crate::theme::radius::SM)
        .fill(k.c.text_base.alpha(0.05))
        .child(super::parts::scrollbar(k, inner))
}

fn detail_label(k: &Kit, title: &str) -> El {
    text(tr(title))
        .font(font(k, 12.0, 600.0))
        .color(k.c.text_muted)
}

// One model response can launch several tools. Number the shared request so its
// estimate is not mistaken for a separate charge on each parallel step.
fn step_metrics(trace: &Value, step: &Value) -> Vec<String> {
    let mut fields = Vec::new();
    let duration = |ms: f64| {
        if ms < 1.0 {
            format!("{ms:.2} ms")
        } else if ms < 1000.0 {
            format!("{ms:.0} ms")
        } else {
            format!("{:.2} s", ms / 1000.0)
        }
    };
    if let Some(ms) = step["duration_ms"].as_f64() {
        fields.push(t("工具用时 {0}", &[&duration(ms)]));
    }
    if let Some(id) = step["model_call_id"].as_i64()
        && let Some((at, call)) = trace["model_calls"]
            .as_array()
            .and_then(|calls| calls.iter().enumerate().find(|(_, v)| v["id"] == id))
    {
        if let Some(ms) = call["duration_ms"].as_f64() {
            fields.push(format!(
                "{}\u{2003}{}",
                t("模型请求 #{0}", &[&(at + 1).to_string()]),
                duration(ms)
            ));
        }
        if let Some(retries) = call["retries"].as_u64().filter(|r| *r > 0) {
            fields.push(t("重试 {0} 次", &[&retries.to_string()]));
        }
        if let Some(tokens) = call["usage"]["tokens"].as_u64() {
            fields.push(format!("{} {tokens}", tr("Token")));
        }
        if let Some(cost) = call["usage"]["cost"].as_f64() {
            let amount = if cost > 0.0 && cost < 0.0001 {
                "< $0.0001".to_owned()
            } else {
                format!("${cost:.4}")
            };
            fields.push(t("预估费用 {0}", &[&amount]));
        }
    }
    fields
}

#[test]
fn step_metrics_link_shared_calls_and_omit_unreported_values() {
    use serde_json::json;
    let trace = json!({"model_calls":[{"id":2,"duration_ms":2345,"retries":1,"usage":{"tokens":123,"cost":0.0021}}]});
    let metrics = step_metrics(&trace, &json!({"model_call_id":2,"duration_ms":3}));
    assert_eq!(metrics.len(), 5);
    for value in ["3 ms", "#1", "2.35 s", "123", "$0.0021"] {
        assert!(metrics.iter().any(|line| line.contains(value)));
    }
    assert!(step_metrics(&trace, &json!({"model_call_id":4})).is_empty());
}

fn step_detail(
    s: &State,
    k: &Kit,
    key: &str,
    steps_path: &str,
    step_id: &str,
    occurrence: usize,
    live: bool,
) -> El {
    let mut box_ = col()
        .key(format!("{key}-detail"))
        .w_full()
        .min_w(0.0)
        .pl(24.0)
        .pt(4.0)
        .pb(4.0)
        .gap(6.0);
    let refresh = |suffix: &str, title: &str| {
        let path = steps_path.to_owned();
        icon_button_off(
            format!("{key}-{suffix}"),
            tr(title),
            &icons::REFRESH,
            28.0,
            k,
            !s.ready,
            move |s| request_steps(s, &path),
        )
    };
    let cached = s.panel_cache.get(steps_path);
    let loading = cached.is_some_and(Value::is_null);
    let error = cached.and_then(|value| value["error"].as_str());
    let captions = ["正在读取步骤详情…", "尚未读取步骤详情"];
    let Some(cached) = cached.filter(|_| !loading && error.is_none()) else {
        let mut status = super::parts::read_status(
            k,
            captions,
            error,
            (!loading).then(|| refresh("retry", "重试")),
        );
        if loading {
            status = status.key(format!("{key}-loading")).role("status");
        } else if error.is_some() {
            status = status.key(format!("{key}-error"));
        }
        return box_.child(status);
    };
    let detail = cached["steps"].as_array().and_then(|list| {
        list.iter()
            .filter(|item| item["id"].as_str() == Some(step_id))
            .nth(occurrence)
    });
    let Some(detail) = detail else {
        let missing = if live {
            "运行中，暂无输出"
        } else {
            "暂无此步骤详情"
        };
        return box_.child(super::parts::read_status(
            k,
            [captions[0], missing],
            None,
            Some(refresh("refresh", "刷新")),
        ));
    };

    let metrics = step_metrics(cached, detail);
    let mut has_content = !metrics.is_empty();
    if has_content {
        let mut summary = row().w_full().min_w(0.0).flex_wrap().gap(8.0);
        for metric in metrics {
            summary = summary.child(
                text(metric)
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.text_muted),
            );
        }
        box_ = box_.child(summary);
    }
    let command = detail["command"].as_str().filter(|v| !v.trim().is_empty());
    let exit_code = detail["exit_code"].as_i64();
    if command.is_some() || exit_code.is_some() {
        has_content = true;
        let mut head = row().w_full().min_w(0.0).gap(8.0).center_y();
        if let Some(cmd) = command {
            head = head.child(
                row()
                    .min_w(0.0)
                    .grow(1.0)
                    .scroll_x()
                    .px(8.0)
                    .py(5.0)
                    .radius(crate::theme::radius::SM)
                    .fill(k.c.text_base.alpha(0.05))
                    .child(
                        text(cmd.to_owned())
                            .font(super::code_block::mono(k))
                            .color(k.c.text_base)
                            .selectable(true),
                    ),
            );
        }
        if let Some(code) = exit_code {
            let tone = if code == 0 {
                super::badge::Tone::Success
            } else {
                super::badge::Tone::Danger
            };
            head = head.child(super::badge::badge(
                t("退出码 {0}", &[&code.to_string()]),
                tone,
                k,
            ));
        }
        box_ = box_.child(head);
    }

    if command.is_none()
        && let Some(input) = detail["input"].as_str().filter(|v| !v.trim().is_empty())
    {
        has_content = true;
        box_ = box_
            .child(detail_label(k, "输入"))
            .child(mono_box(k, input, k.c.text_base, 140.0));
    }

    if let Some(output) = detail["output"].as_str().filter(|v| !v.trim().is_empty()) {
        has_content = true;
        box_ = box_
            .child(detail_label(k, "输出"))
            .child(mono_box(k, output, k.c.text_base, 220.0));
    }

    if let Some(err) = detail["error"].as_str().filter(|v| !v.trim().is_empty()) {
        has_content = true;
        box_ = box_
            .child(detail_label(k, "错误"))
            .child(mono_box(k, err, k.c.danger.fg, 220.0));
    }

    if let Some(diff_str) = detail["diff"].as_str().filter(|v| !v.trim().is_empty()) {
        has_content = true;
        box_ = box_.child(super::changes::diff(k, diff_str));
    }

    if detail["truncated"] == true {
        box_ = box_.child(
            text(tr("输出已截断"))
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted),
        );
    } else if !has_content {
        box_ = box_.child(
            text(tr("暂无更多输出"))
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted),
        );
    }
    box_
}

pub(super) fn can_identify_retry(text: &str) -> bool {
    !text.trim().is_empty()
        && !text.contains('…')
        && !text.ends_with("...")
        && !text.contains("[redacted]")
}

/// Only an exact later success can resolve a failed step. Keep every attempt in the details.
fn unresolved_failures(steps: &[Value], completed: bool) -> usize {
    let failures = steps
        .iter()
        .filter(|step| step["status"] == "failed")
        .count();
    if !completed || failures == 0 {
        return failures;
    }
    let mut succeeded = std::collections::HashSet::new();
    let mut failed = 0;
    for step in steps.iter().rev() {
        let kind = step["kind"].as_str().unwrap_or("");
        let text = step["text"].as_str().unwrap_or("");
        let retryable = matches!(kind, "command" | "read") && can_identify_retry(text);
        if retryable && step["status"] == "done" {
            succeeded.insert((kind, text));
        } else if step["status"] == "failed" && !succeeded.contains(&(kind, text)) {
            failed += 1;
        }
    }
    failed
}

pub(super) fn count(steps: &[Value], completed: bool) -> String {
    let failed = unresolved_failures(steps, completed);
    let mut count = vec![t("{0} 步", &[&steps.len().to_string()])];
    if failed > 0 {
        count.push(t("{0} 步失败", &[&failed.to_string()]));
    }
    count.join("\u{2003}")
}

pub(super) fn open_virtual_browser(s: &mut State) {
    if super::island_dock::narrow(s) {
        if let Some(bot_id) = super::chat_side::virtual_browser_bot_id(s) {
            super::panels::screen::open_virtual_browser_page(s, &bot_id);
        }
    } else {
        super::chat_side::open_tab(s, crate::model::ChatSideTab::Browser);
    }
}

pub(super) fn open_virtual_browser_link(s: &State, k: &Kit, key: String) -> Option<El> {
    if !s.virtual_browser_active() {
        return None;
    }
    Some(
        link_capsule(
            k,
            &key,
            &tr("查看虚拟浏览器"),
            k.c.text_accent,
            Some(&icons::GLOBE),
        )
        .on_press(open_virtual_browser),
    )
}

/// Developer-aware steps list: in developer mode, each step with a correlation `id` expands
/// inline to show its command, exit code, input/output, error and unified diff.
pub(super) fn list_in(s: &State, k: &Kit, task: &str, steps: &[Value], live: bool) -> El {
    let bot = s.developer.then_some(s.selected.as_deref()).flatten();
    let steps_path = bot
        .filter(|b| !b.is_empty() && !task.is_empty())
        .map(|b| steps_endpoint(b, task));
    let mut shown = col().role("list").min_w(0.0).grow(1.0).gap(6.0);
    let mut browser_link_shown = false;
    let mut occurrences = std::collections::HashMap::new();
    for (i, step) in steps.iter().enumerate() {
        let row_key = format!("run-steps-{task}-{i}");
        let is_web = step["kind"] == "web";
        let browser_link = if is_web && !browser_link_shown {
            let link = open_virtual_browser_link(s, k, format!("{row_key}-open-browser"));
            if link.is_some() {
                browser_link_shown = true;
            }
            link
        } else {
            None
        };
        let step_id = step["id"].as_str().filter(|id| !id.is_empty());
        let (Some(steps_path), Some(step_id)) = (&steps_path, step_id) else {
            let view = if s.developer {
                StepView::Developer(None)
            } else {
                StepView::Plain
            };
            let item = step_row(k, row_key, step, live, view);
            if let Some(link) = browser_link {
                shown = shown.child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(6.0)
                        .center_y()
                        .flex_wrap()
                        .child(item.grow(1.0))
                        .child(link),
                );
            } else {
                shown = shown.child(item);
            }
            continue;
        };
        let seen = occurrences.entry(step_id).or_insert(0_usize);
        let occurrence = *seen;
        *seen += 1;
        let toggle_key = format!("run-step-open-{task}-{step_id}-{occurrence}");
        let opened = s.edits.contains_key(&toggle_key);
        let press_toggle = toggle_key.clone();
        let press_path = steps_path.clone();
        let press_step_id = step_id.to_owned();
        let disclosure = StepView::Developer(Some(opened));
        let head =
            step_row(k, row_key.clone(), step, live, disclosure).on_press(move |s: &mut State| {
                let was_open = s.edits.remove(&press_toggle).is_some();
                if !was_open {
                    s.edits
                        .insert(press_toggle.clone(), rune::TextEdit::default());
                    let cached = s.panel_cache.get(&press_path);
                    let in_flight = cached.is_some_and(Value::is_null);
                    let has_step = cached
                        .and_then(|v| v["steps"].as_array())
                        .is_some_and(|list| {
                            list.iter()
                                .filter(|item| item["id"].as_str() == Some(press_step_id.as_str()))
                                .nth(occurrence)
                                .is_some_and(|item| item["status"] != "running")
                        });
                    if !in_flight && !has_step {
                        request_steps(s, &press_path);
                    }
                }
            });
        let head_line = if let Some(link) = browser_link {
            row()
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .flex_wrap()
                .child(head.grow(1.0))
                .child(link)
        } else {
            head
        };
        let detail =
            opened.then(|| step_detail(s, k, &row_key, steps_path, step_id, occurrence, live));
        shown = shown.child(
            col()
                .key(format!("{row_key}-wrap"))
                .w_full()
                .min_w(0.0)
                .gap(2.0)
                .child(head_line)
                .children(detail),
        );
    }
    if !s.developer
        && steps
            .iter()
            .any(|step| matches!(step["kind"].as_str(), Some("command" | "edit")))
    {
        shown = shown.child(
            super::text_link(
                k,
                &format!("run-steps-enable-dev-{task}"),
                &tr("开启开发者模式"),
                |s: &mut State| s.developer = true,
            )
            .help(tr("想查看命令输出和退出码？"))
            .self_start(),
        );
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};
    use serde_json::json;

    #[test]
    fn only_running_is_live() {
        let mut steps = [
            json!({"kind":"read","text":"draft.md","status":"running"}),
            json!({"kind":"read","text":"notes.md","status":"failed"}),
        ];
        assert_eq!(
            live_activity(&steps),
            Some(said_for(&steps[0], StepView::Plain))
        );
        steps[0]["status"] = json!("done");
        assert_eq!(live_activity(&steps), None);
        assert_eq!(live_activity(&steps[..1]), None);
    }

    #[test]
    fn failure_label_without_reason() {
        let mut rt = Runtime::new(
            State::default(),
            |s, _| {
                let steps = [
                    json!({"kind":"read","text":"draft.md","status":"failed"}),
                    json!({"kind":"read","text":"draft.md","status":"done"}),
                ];
                list_in(s, &crate::theme::kit(false), "t", &steps, false)
            },
            (320.0, 240.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let label = |key: &str| {
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap()
                .label
                .unwrap()
        };
        let name = t("查看 {0}", &["draft.md"]);
        assert_eq!(label("run-steps-t-0"), format!("{name}, {}", tr("失败")));
        assert_eq!(label("run-steps-t-1"), name);
    }

    #[test]
    fn developer_steps_expand_and_fetch_details_on_demand() {
        let state = State {
            developer: true,
            ready: true,
            selected: Some("bot-1".into()),
            messages: vec![json!({
                "run_steps": [{
                    "id": "call_1",
                    "kind": "command",
                    "text": "cargo test",
                    "status": "done",
                }]
            })],
            ..State::default()
        };
        let mut rt = Runtime::new(
            state,
            |s, _| {
                let steps = s.messages[0]["run_steps"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                list_in(s, &crate::theme::kit(false), "task-1", steps, false)
            },
            (520.0, 420.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let (x, y) = rt.find("run-steps-task-1-0").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);

        let expected_path = "/bots/bot-1/turns/task-1/steps";
        assert!(
            rt.state
                .panel_cache
                .get(expected_path)
                .is_some_and(Value::is_null)
        );
        assert!(
            rt.state
                .actions
                .iter()
                .any(|a| matches!(a, Action::ReadPanel(p) if p == expected_path))
        );
        assert!(rt.find("run-steps-task-1-0-loading").is_some());

        // Error state shows retry button which re-dispatches ReadPanel.
        rt.update(|s, _| {
            s.actions.clear();
            s.panel_cache
                .insert(expected_path.into(), json!({"error": "读取失败"}));
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("run-steps-task-1-0-error").is_some());
        let (rx, ry) = rt.find("run-steps-task-1-0-retry").unwrap();
        rt.pointer_down(rx, ry);
        rt.pointer_up(rx, ry);
        rt.frame(0.0);
        assert!(
            rt.state
                .actions
                .iter()
                .any(|a| matches!(a, Action::ReadPanel(p) if p == expected_path)),
            "retry at ({rx},{ry}), cache={:?}, actions={}",
            rt.state.panel_cache.get(expected_path),
            rt.state.actions.len()
        );

        // Populate fetched step details and verify command, exit badge, output, diff and notice render.
        rt.update(|s, _| {
            s.panel_cache.insert(
                expected_path.into(),
                json!({
                    "task_id": "task-1",
                    "model_calls":[{"id":8,"duration_ms":1250,"retries":2,"usage":{"cost":0.0123,"tokens":516}}],
                    "steps": [{
                        "duration_ms":12.0,"model_call_id":8,
                        "id": "call_1",
                        "kind": "command",
                        "name": "bash",
                        "status": "done",
                        "command": "cargo test --lib",
                        "exit_code": 0,
                        "output": "test result: ok. 12 passed",
                        "diff": "@@ -1,1 +1,1 @@\n-old\n+new\n",
                        "truncated": true
                    }]
                }),
            );
        });
        rt.frame(0.0);
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(texts.iter().any(|t| t.contains("cargo test --lib")));
        for value in ["12 ms", "1.25 s", "516", "$0.0123"] {
            assert!(texts.iter().any(|t| t.contains(value)));
        }
        assert!(texts.iter().any(|t| t.contains("退出码 0")));
        assert!(texts.iter().any(|t| t.contains("test result: ok")));
        assert!(texts.iter().any(|t| t.contains("+new")));
        assert!(texts.iter().any(|t| t.contains("输出已截断")));
    }

    #[test]
    fn browser_steps_have_clear_labels_and_inline_open_browser_button() {
        let state = State {
            developer: false,
            ready: true,
            selected: Some("bot-1".into()),
            virtual_browser: Some(json!({
                "active": true,
                "surface_id": "virtual:bot-1",
                "url": "https://example.com",
                "title": "Example",
                "held": false,
                "can_go_back": false,
                "can_go_forward": false,
            })),
            messages: vec![json!({
                "run_steps": [
                    {"id": "b1", "kind": "web", "tool": "browser_navigate", "text": "https://example.com", "status": "done"},
                    {"id": "b2", "kind": "web", "tool": "browser_click", "text": "Sign in", "status": "done"},
                    {"id": "b3", "kind": "web", "tool": "browser_type", "text": "", "status": "done"},
                    {"id": "b4", "kind": "web", "tool": "browser_screenshot", "text": "", "status": "done"},
                    {"id": "b5", "kind": "web", "tool": "browser_read", "text": "", "status": "done"}
                ]
            })],
            ..State::default()
        };
        let mut rt = Runtime::new(
            state,
            |s, _| {
                let steps = s.messages[0]["run_steps"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                list_in(s, &crate::theme::kit(false), "task-b", steps, false)
            },
            (520.0, 420.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(texts.iter().any(|t| t.contains("https://example.com")));
        assert!(texts.iter().any(|t| t.contains("Sign in")));
        assert!(rt.find("run-steps-task-b-0-open-browser").is_some());
        for i in 1..5 {
            assert!(
                rt.find(&format!("run-steps-task-b-{i}-open-browser"))
                    .is_none(),
                "only the first web step may render the open-browser button (unexpected on step {i})"
            );
        }

        let (x, y) = rt.find("run-steps-task-b-0-open-browser").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0);
        assert!(rt.state.chat_side);
        assert_eq!(rt.state.chat_side_tab, crate::model::ChatSideTab::Browser);
    }
}

#[test]
fn collapsed_summary_only_quiets_confirmed_retries_after_completion() {
    use serde_json::json;
    let failed = json!({"status":"failed","kind":"command","text":"cargo test"});
    let retry = json!({"status":"done","kind":"command","text":"cargo test"});
    let steps = [failed.clone(), retry.clone()];
    assert_eq!(unresolved_failures(&steps, false), 1);
    assert_eq!(unresolved_failures(&steps, true), 0);
    assert_eq!(unresolved_failures(&[retry, failed.clone()], true), 1);
    for other in [
        json!({"status":"done","kind":"command","text":"cargo check"}),
        json!({"status":"done","kind":"read","text":"cargo test"}),
        json!({"status":"running","kind":"command","text":"cargo test"}),
    ] {
        assert_eq!(unresolved_failures(&[failed.clone(), other], true), 1);
    }
}

#[cfg(test)]
#[test]
fn a_step_names_the_whole_file_with_the_spaces_in_it() {
    for (text, name) in [
        ("/Users/a/My Documents/Q3 report.xlsx", "Q3 report.xlsx"),
        ("资料/年度 报告.xlsx +2", "年度 报告.xlsx"),
        ("src/main.rs +3/-2", "main.rs"),
        ("notes/a +b.md", "a +b.md"),
        ("+1", "+1"),
    ] {
        assert_eq!(friendly_basename(text), Some(name), "{text}");
    }
}

#[cfg(test)]
#[test]
fn normal_mode_surfaces_specific_command_search_and_single_line_error_targets() {
    use rune::{Env, Runtime};
    use serde_json::json;

    let state = State {
        developer: false,
        ready: true,
        selected: Some("bot-1".into()),
        messages: vec![json!({
            "run_steps": [
                {"id": "s1", "kind": "read", "text": "client-rune/src/view/conversation.rs", "status": "done"},
                {"id": "s2", "kind": "command", "text": "cd /tmp && RUST_LOG=info cargo nextest run --workspace", "status": "done"},
                {"id": "s3", "kind": "search", "text": "delta_only", "status": "done"},
                {"id": "s4", "kind": "command", "text": "python3 scripts/deploy.py --prod", "status": "failed",
                 "error": "Error: permission denied on /etc/hosts\n  at frame 1\n  at frame 2"}
            ]
        })],
        ..State::default()
    };
    let mut rt = Runtime::new(
        state,
        |s, _| {
            let steps = s.messages[0]["run_steps"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            list_in(s, &crate::theme::kit(false), "task-plain", steps, false)
        },
        (620.0, 420.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(texts.iter().any(|t| t.contains("查看 conversation.rs")));
    assert!(
        texts
            .iter()
            .any(|t| t.contains("运行脚本或命令\u{2003}cargo nextest"))
    );
    assert!(!texts.iter().any(|t| t.contains("--workspace")));
    assert!(texts.iter().any(|t| t.contains("搜索 delta_only")));
    assert!(
        texts
            .iter()
            .any(|t| t.contains("这一步执行未成功：permission denied on /etc/hosts"))
    );
    assert!(!texts.iter().any(|t| t.contains("at frame 1")));
    // What a refusal tells the Bot to do next is not for the reader.
    assert_eq!(
        friendly_error_reason("用户没有允许这一步。换个不需要它的做法，或者问用户怎么办。"),
        Some(tr("这一步没有获准，所以没有做。"))
    );
}
