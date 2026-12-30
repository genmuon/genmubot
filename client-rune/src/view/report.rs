//! Only compare successful, visible reports in the same conversation. No model
//! call or additional history fetch is needed to read a change.
use super::*;
use std::collections::HashMap;

pub(super) fn previous(
    messages: &[Value],
    visible: &[usize],
    hosts: &HashMap<String, usize>,
) -> HashMap<usize, usize> {
    let mut last = HashMap::new();
    let mut pairs = HashMap::new();
    for &i in visible {
        let m = &messages[i];
        let Some(id) = m.str_nonempty("routine_id") else {
            continue;
        };
        let Some(task) = m.str_nonempty("task_id") else {
            continue;
        };
        if hosts.get(task) != Some(&i)
            || m["role"] != "assistant"
            || m["task_status"] != "completed"
            || m["failed"] == true
            || m["stopped"] == true
            || m["streaming"] == true
            || m.str_nonempty("text").is_none()
        {
            continue;
        }
        let scope = (id, m["thread"].as_str(), m["speaker"].as_str());
        if let Some(before) = last.insert(scope, i) {
            pairs.insert(i, before);
        }
    }
    pairs
}

pub(super) fn chat(s: &State, k: &Kit, before: &Value, now: &Value) -> Option<(El, bool)> {
    comparison(s, k, "chat", before, now, "text")
}

pub(super) fn history(
    s: &State,
    k: &Kit,
    prefix: &str,
    now: &Value,
    older: &[Value],
) -> Option<El> {
    if now["status"] != "completed" {
        return None;
    }
    let source = now.str_nonempty("report_text")?;
    let before = older.iter().find(|r| {
        r["status"] == "completed"
            && r["thread"] == now["thread"]
            && r.str_nonempty("reply").is_some()
    });
    let full = || super::markdown::said(s, source, k);
    if let Some((strip, compact)) =
        before.and_then(|r| comparison(s, k, prefix, r, now, "report_text"))
    {
        return Some(if compact {
            strip
        } else {
            col().w_full().gap(4.).child(strip).child(full())
        });
    }
    // Old servers and clipped replies never supply report_text. Only render the
    // complete source, never a truncated or reformatted table, as Markdown.
    if (source.lines().count() > 10 || source.chars().count() > 320)
        && let Some(task) = now.str_nonempty("task_id")
    {
        let key = format!("report-{prefix}-{task}-read");
        let open = s.edits.contains_key(&key);
        return Some(
            col()
                .w_full()
                .gap(4.)
                .child(quiet_disclosure(k, key.clone(), tr("全文"), open).on_press(
                    move |s: &mut State| {
                        s.toggle_edit_flag(&key);
                    },
                ))
                .children(open.then(full)),
        );
    }
    Some(full())
}

#[derive(Debug, PartialEq)]
struct Change<'a> {
    key: &'a str,
    before: Option<&'a str>,
    now: Option<&'a str>,
}

fn label(line: &str) -> Option<&str> {
    let bare = line.trim_start_matches(['-', '*', ' ', '|', '•']);
    let (name, rest) = bare.split_once(['：', ':', '|'])?;
    let name = name.trim_end_matches([' ', '*']);
    (!name.is_empty()
        && !rest.trim().is_empty()
        && !name.contains(['[', '/'])
        && !rest.starts_with("//"))
    .then_some(name)
}

fn lines(text: &str) -> Option<(Vec<&str>, Vec<&str>)> {
    // Never slice a card, a code block, or an oversized report into a partial diff.
    if text.len() > 16000 || text.contains("```") || text.contains("~~~") {
        return None;
    }
    let mut rows = Vec::new();
    let mut headers = Vec::new();
    let mut labels = std::collections::HashSet::new();
    let mut lines = text.lines().map(str::trim).peekable();
    while let Some(line) = lines.next() {
        if line.is_empty() || line.trim_matches(['|', '-', ':', ' ']).is_empty() {
            continue;
        }
        let table_header = line.contains('|')
            && lines.peek().is_some_and(|l| {
                l.contains('|')
                    && l.contains("---")
                    && l.trim_matches(['|', '-', ':', ' ']).is_empty()
            });
        if line.starts_with('#') || table_header {
            if !rows.is_empty() {
                return None;
            }
            headers.push(line);
            if table_header {
                lines.next();
            }
            continue;
        }
        // Trimming empty cells could subtract an order count from a return count.
        let cells = line.strip_prefix('|').unwrap_or(line);
        let cells = cells.strip_suffix('|').unwrap_or(cells);
        if cells.split('|').any(|cell| cell.trim().is_empty()) {
            return None;
        }
        if label(line).is_some_and(|key| !labels.insert(key)) {
            return None;
        }
        rows.push(line);
        if rows.len() > 128 {
            return None;
        }
    }
    (!rows.is_empty()).then_some((rows, headers))
}

fn compare<'a>(before: &'a str, now: &'a str) -> Option<(Vec<Change<'a>>, Vec<&'a str>)> {
    let (old, old_headers) = lines(before)?;
    let (new, new_headers) = lines(now)?;
    // A header can change the currency, time span or meaning of every cell.
    if old_headers != new_headers {
        return None;
    }
    let mut same = Vec::new();
    let mut changed = Vec::new();
    let mut remaining = old;
    let mut added = Vec::new();
    for line in &new {
        if let Some(i) = remaining.iter().position(|m| m == line) {
            same.push(remaining.remove(i));
        } else {
            added.push(*line)
        }
    }
    for line in added {
        // Only pair an unambiguous field. A missing or renamed metric is not zero.
        let pair = label(line).and_then(|key| {
            let i = remaining.iter().position(|v| label(v) == Some(key))?;
            Some((key, remaining.remove(i)))
        });
        changed.push(Change {
            key: pair.map_or("", |p| p.0),
            before: pair.map(|p| p.1),
            now: Some(line),
        });
    }
    changed.extend(remaining.into_iter().map(|line| Change {
        key: "",
        before: Some(line),
        now: None,
    }));
    if changed.len() > 24 || (same.is_empty() && changed.iter().all(|c| c.key.is_empty())) {
        return None;
    }
    Some((changed, same))
}

fn values(line: &str) -> &str {
    line.trim_start_matches(['-', '*', ' ', '|', '•'])
        .split_once(['：', ':', '|'])
        .map(|(_, value)| value.trim_matches(['*', ' ', '|']))
        .unwrap_or(line)
}

fn cells_text(line: &str) -> String {
    line.replace(" | ", "\u{2003}")
}

fn field_row(k: &Kit, line: &str) -> El {
    let cells = row().w_full().min_w(0.0).gap(8.0).py(4.0).px(6.0);
    if let Some(key) = label(line) {
        cells.child(titled_or_under(
            copy(key, k),
            copy(cells_text(values(line)), k),
        ))
    } else {
        cells.child(copy(line, k).min_w(0.0).grow(1.0))
    }
}

/// Subtract only plain integer counts or amounts with identical units.
/// Anything less certain (a rate, range, decimal or multiple columns) stays verbatim.
fn delta(old: &str, new: &str) -> Option<String> {
    fn amount(raw: &str) -> Option<(&str, i64, &str)> {
        let rest = raw.trim_start_matches(['¥', '￥', '$', '€', '£']);
        let currency = &raw[..raw.len() - rest.len()];
        let digits = rest.trim_end_matches(['人', '家', '次', '笔', '件']);
        let unit = &rest[digits.len()..];
        if digits.is_empty() || digits.starts_with('0') && digits.len() > 1 {
            return None;
        }
        let normalized = digits.replace(',', "");
        if !normalized.bytes().all(|b| b.is_ascii_digit())
            || (digits.contains(',')
                && (currency.is_empty() || super::money::grouped(&normalized) != digits))
        {
            return None;
        }
        Some((currency, normalized.parse().ok()?, unit))
    }
    let (a, x, u) = amount(old)?;
    let (b, y, v) = amount(new)?;
    if a != b || u != v || x == y {
        return None;
    }
    let sign = if y > x { "+" } else { "−" };
    Some(format!(
        "{sign}{b}{}{v}",
        super::money::grouped(&x.abs_diff(y).to_string())
    ))
}

fn comparison(
    s: &State,
    k: &Kit,
    prefix: &str,
    before: &Value,
    now: &Value,
    field: &str,
) -> Option<(El, bool)> {
    let old = before.str_nonempty("task_id")?;
    let task = now.str_nonempty("task_id")?;
    if old == task {
        return None;
    }
    let (changes, same) = compare(before[field].as_str()?, now[field].as_str()?)?;
    let key = format!("report-{prefix}-{task}-{old}");
    let full = s.edits.contains_key(&key);
    let items = [
        ("changes", tr("只看变化"), false, &icons::CHART_COLUMN),
        ("full", tr("全文"), true, &panels::icons::FILE_TEXT),
    ];
    let room = s.widgets.reply_room.get();
    let narrow = field == "text"
        && room > 0.0
        && tabs::text_width(k, items.iter().map(|(_, name, ..)| name.as_str())) > room;
    let mut strip = tabs::choices(k, &key, "本期变化");
    for (id, name, details, glyph) in items {
        let toggle = key.clone();
        let choose = move |s: &mut State| {
            if s.edits.contains_key(&toggle) != details {
                s.toggle_edit_flag(&toggle);
            }
        };
        let id = format!("{key}-{id}");
        let selected = details == full;
        strip = strip.child(if narrow && !selected {
            tabs::compact(k, &key, &id, (&name, glyph), false, false, choose)
        } else {
            let tab = tabs::choice(k, &id, &name, selected, false, choose);
            if narrow { tab.px(6.0) } else { tab }
        });
    }
    let mut body = col()
        .key(format!("{key}-body"))
        .min_w(0.0)
        .w_full()
        .gap(4.0)
        .child(strip.self_start().max_w_full());
    if full {
        return Some((body, false));
    }
    let mut rows = Vec::new();
    if changes.is_empty() {
        rows.push(muted(tr("没有变化"), k).py(4.0));
    }
    for (i, change) in changes.iter().enumerate() {
        let flag = format!("{key}-item-{i}");
        let open = s.edits.contains_key(&flag);
        let item = match (change.before, change.now) {
            (Some(old), Some(new)) => {
                let amount = |value: String| {
                    copy(value, k)
                        .font(font(k, 13.0, 600.0))
                        .color(k.c.text_accent)
                        .min_w(0.0)
                        .shrink()
                };
                let (value, displayed) = if let Some(value) = delta(values(old), values(new)) {
                    let displayed = amount(value.clone());
                    (value, displayed)
                } else {
                    let was = cells_text(values(old));
                    let now = format!("→ {}", cells_text(values(new)));
                    (
                        format!("{was} {now}"),
                        row()
                            .flex_wrap()
                            .justify_end()
                            .gaps(2., 6.)
                            .child(amount(was))
                            .child(amount(now)),
                    )
                };
                let title = change.key.to_owned();
                let disclosure = row()
                    .key(flag.clone())
                    .w_full()
                    .min_h(36.0)
                    .gap(10.0)
                    .px(6.0)
                    .role("button")
                    .label(format!("{title} {value}"))
                    .focusable(true)
                    .expanded(open)
                    .items_start()
                    .py(8.0)
                    .radius(crate::theme::radius::SM)
                    .hover(crate::theme::hover_fill(k))
                    .focus_halo(k, crate::theme::radius::SM)
                    .child(titled_or_under(copy(title, k), displayed))
                    .child(disclosure_chevron(k, open).mt(3.))
                    .on_press(move |s: &mut State| {
                        s.toggle_edit_flag(&flag);
                    });
                let mut item = col().w_full().min_w(0.0).py(2.0).child(disclosure);
                if open {
                    for (title, line) in [("上次", values(old)), ("本次", values(new))] {
                        item = item.child(row().w_full().gap(8.0).px(6.0).child(titled_or_under(
                            muted(tr(title), k),
                            copy(cells_text(line), k),
                        )));
                    }
                }
                item
            }
            (old, new) => row()
                .w_full()
                .px(6.0)
                .py(4.0)
                .gap(8.0)
                .child(muted(tr(if new.is_some() { "新增" } else { "已移除" }), k))
                .center_y()
                .child(field_row(k, new.or(old).unwrap_or_default()).grow(1.0)),
        };
        rows.push(item);
    }
    if !same.is_empty() {
        let flag = format!("{key}-same");
        let open = s.edits.contains_key(&flag);
        let mut item = col().gap(4.0).w_full().child(
            quiet_disclosure(
                k,
                flag.clone(),
                format!("{}  {}", tr("未变"), same.len()),
                open,
            )
            .on_press(move |s: &mut State| {
                s.toggle_edit_flag(&flag);
            }),
        );
        if open {
            item = item.child(divided(
                k,
                same.into_iter().map(|line| field_row(k, line)).collect(),
            ));
        }
        rows.push(item);
    }
    body = body.child(divided(k, rows));
    Some((body, true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};
    use serde_json::json;

    fn history_view(s: &State, _: &mut rune::Cx<State>) -> El {
        let kit = crate::theme::kit(false);
        col()
            .w_full()
            .children(history(s, &kit, "test", &s.messages[0], &s.messages[1..]))
    }

    #[test]
    fn chat_comparison_keeps_both_actions_within_the_bubble_and_switches_back() {
        let s = State::default();
        let room = 106.;
        s.widgets.reply_room.set(room);
        let mut rt = Runtime::new(
            s,
            |s, _| {
                let old = json!({"task_id":"old","text":"Total: 12"});
                let new = json!({"task_id":"new","text":"Total: 15"});
                chat(s, &crate::theme::kit(false), &old, &new).unwrap().0
            },
            (room, 320.),
            Env::new(false, 1.),
        );
        rt.frame(0.);
        for (target, full) in [("full", true), ("changes", false)] {
            rt.settle_all();
            rt.frame(0.);
            let key = "report-chat-new-old";
            for tab in ["changes", "full"] {
                let [x, _, width, _] = rt.presented(&format!("{key}-{tab}")).unwrap().0;
                assert!(x >= 0. && width >= 24. && x + width <= room + 1.);
            }
            let (x, y) = rt.find(&format!("{key}-{target}")).unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.);
            assert_eq!(rt.state.edits.contains_key(key), full);
        }
    }

    #[test]
    fn history_keeps_the_first_table_and_only_folds_a_long_source() {
        let source = "| 指标 | 本周 |\n|---|---|\n| 总营收 | ¥3,797.09 |";
        let s = State::default();
        let k = crate::theme::kit(false);
        let mut report = json!({"task_id":"first","status":"completed","report_text":source});
        assert!(history(&s, &k, "test", &report, &[]).is_some());
        for missing in [
            json!({"status":"completed","reply":"summary"}),
            json!({"status":"failed","report_text":source}),
        ] {
            assert!(history(&s, &k, "test", &missing, &[]).is_none());
        }
        report["report_text"] = Value::from(format!("{source}{}", "\n| 订单 | 10 |".repeat(10)));
        let mut s = s;
        s.messages.push(report);
        let mut rt = Runtime::new(s, history_view, (320., 720.), Env::new(false, 1.));
        rt.frame(0.);
        let (x, y) = rt.find("report-test-first-read").unwrap();
        let before = rt.elements().len();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        assert!(rt.elements().len() > before);
        assert!(rt.find("report-test-first-read").is_some());
    }

    #[test]
    fn long_values_do_not_break_the_metric_name_or_escape_a_narrow_row() {
        for width in [194., 262., 620.] {
            let mut s = State::default();
            for (task, amount) in [("now", "USD 426,800.34"), ("old", "USD 379,700.56")] {
                s.messages
                    .push(json!({"task_id":task,"status":"completed","reply":amount,
                    "report_text":format!("总营收：{amount}\n在营门店：4")}));
            }
            let mut rt = Runtime::new(s, history_view, (width, 480.), Env::new(false, 1.));
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            let [left, top, w, h] = rt.presented("report-test-now-old-item-0").unwrap().0;
            let all = rt.elements();
            for title in ["总营收", "USD 379,700.56", "→ USD 426,800.34"] {
                let [x, y, tw, th] = all
                    .iter()
                    .find(|e| e.text.as_deref() == Some(title))
                    .unwrap()
                    .rect;
                assert!(
                    x >= left - 1.
                        && x + tw <= left + w + 1.
                        && y >= top - 1.
                        && y + th <= top + h + 1.
                        && th < 30.,
                    "{title} at {x},{y} {tw}x{th} in {width}"
                );
            }
        }
    }

    #[test]
    fn reports_keep_units_and_skip_table_chrome() {
        assert_eq!(delta("¥379,700", "¥426,800").as_deref(), Some("+¥47,100"));
        assert_eq!(delta("12人", "9人").as_deref(), Some("−3人"));
        for (old, new) in [
            ("2%", "4%"),
            ("¥1", "$2"),
            ("1,123", "2,111"),
            ("10", "10人"),
            ("1.2", "1.4"),
            ("1 | 2", "2 | 3"),
        ] {
            assert_eq!(delta(old, new), None);
        }
        let table = "## Sales\n| Region | Total |\n| --- | ---: |\n| East | 42 |";
        assert_eq!(compare(table, table).unwrap().1, ["| East | 42 |"]);
        assert!(compare(table, &table.replace("Total", "Total (USD)")).is_none());
        assert!(compare(table, &table.replace("Sales", "Refunds")).is_none());
    }
    #[test]
    fn reports_keep_the_full_reply_when_rows_can_change_places_between_sections() {
        let old = "## East\nSales: 10\n## West\nSales: 20";
        let new = "## East\nSales: 20\n## West\nSales: 10";
        assert!(compare(old, new).is_none());
        let header = "| Region | Sales |\n| --- | --- |\n";
        let before = format!("{header}| East | 10 |\n{header}| West | 20 |");
        let after = format!("{header}| West | 20 |\n{header}| East | 10 |");
        assert!(compare(&before, &after).is_none());
    }

    #[test]
    fn reports_keep_empty_cells_in_their_columns() {
        let header = "| Region | Orders | Returns |\n| --- | --- | --- |\n";
        let old = format!("{header}| East | 10 | |");
        let new = format!("{header}| East || 12 |");
        assert!(compare(&old, &new).is_none());
        let old = format!("{header}| East | 10 | 0 |");
        let new = format!("{header}| East | 12 | 0 |");
        assert_eq!(compare(&old, &new).unwrap().0[0].key, "East");
    }

    #[test]
    fn reports_keep_the_full_reply_for_repeated_labels_even_when_values_swap() {
        assert!(compare("Sales: 10\nSales: 20", "Sales: 20\nSales: 10").is_none());
    }

    #[test]
    fn reports_match_unique_fields_and_leave_ambiguous_names_alone() {
        let (changes, same) = compare(
            "营收：¥50\n| 活跃 | 42 |\n地区：东京\n退款：0",
            "地区：东京\n营收：¥60\n| 活跃 | 45 |\n新增：8",
        )
        .unwrap();
        assert_eq!(same, ["地区：东京"]);
        assert_eq!(changes.len(), 4);
        assert_eq!(
            changes[0],
            Change {
                key: "营收",
                before: Some("营收：¥50"),
                now: Some("营收：¥60")
            }
        );
        assert_eq!(values(changes[1].now.unwrap()), "45");
        assert_eq!(changes[2].before, None);
        assert_eq!(changes[3].now, None);
        assert!(compare("A: 1\nA: 2", "A: 3\nA: 4").is_none());
        assert!(compare("A: 1", "~~~\nA: 3\n~~~").is_none());
        assert!(compare("A: 1", &"A: 9\n".repeat(129)).is_none());
        assert!(compare("A: 1", "A: 1").unwrap().0.is_empty());
    }
    #[test]
    fn reports_compare_the_previous_visible_success_without_crossing_conversations() {
        let mut messages = Vec::new();
        let mut hosts = HashMap::new();
        for (i, (id, thread, status)) in [
            ("a", "main", "completed"),
            ("b", "main", "completed"),
            ("a", "main", "failed"),
            ("a", "other", "completed"),
            ("a", "main", "completed"),
            ("a", "main", "running"),
            ("a", "main", "completed"),
            ("a", "main", "completed"),
        ]
        .iter()
        .enumerate()
        {
            let task = i.to_string();
            messages.push(json!({"role":"assistant","text":"Report","task_id":task,"task_status":status,"thread":thread,"routine_id":id}));
            hosts.insert(task, i);
        }
        let pairs = previous(&messages, &[0, 1, 2, 3, 4, 5, 7], &hosts);
        assert_eq!(pairs, HashMap::from([(4, 0), (7, 4)]));
    }
}
