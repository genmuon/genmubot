//! Genmubot UI's scales, kept by reading the views' own source: a size written into a view has
//! to be a step of its scale. One that is off the scale for a reason is a named constant with
//! that reason beside it, so a bare number is always either on the scale or a mistake.
//! Corners and materials have the same kind of test in `ui_tests.rs`.
use std::path::Path;

/// Every view source as (path under `src`, text before its unit tests). The installer (`bin/`)
/// is its own program, the refraction maths (`liquid/`) is not interface, and `theme.rs` is
/// where the tokens themselves are written.
fn views() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut stack = vec![root.clone()];
    let mut found = Vec::new();
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path
                .strip_prefix(&root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if name.starts_with("liquid") || name.starts_with("bin") {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if !name.ends_with(".rs") || name.ends_with("tests.rs") || name == "theme.rs" {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let end = text.find("#[cfg(test)]\nmod tests {").unwrap_or(text.len());
            found.push((name, text[..end].to_owned()));
        }
    }
    assert!(found.len() > 40, "found the views");
    found
}

/// The arguments of the call whose `(` is at `open`, split at its own commas.
fn arguments(text: &str, open: usize) -> Vec<&str> {
    let (mut depth, mut from, mut out) = (0, open + 1, Vec::new());
    for (i, ch) in text[open..].char_indices() {
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth -= 1;
                if depth == 0 {
                    out.push(&text[from..open + i]);
                    break;
                }
            }
            ',' if depth == 1 => {
                out.push(&text[from..open + i]);
                from = open + i + 1;
            }
            _ => {}
        }
    }
    out
}

/// The numbers written out in `argument` as a size: alone, or as a branch of an `if`. A number
/// that scales something else (`size * 0.79`) or bounds it (`height.max(30.0)`) is not a size.
fn written(argument: &str) -> Vec<f32> {
    let number = regex::Regex::new(r"\d+\.\d+").unwrap();
    number
        .find_iter(argument)
        .filter(|n| {
            let before = argument[..n.start()].trim_end();
            let after = argument[n.end()..].trim_start();
            (before.is_empty() || before.ends_with('{'))
                && (after.is_empty() || after.starts_with('}'))
        })
        .map(|n| n.as_str().parse().unwrap())
        .collect()
}

fn line(text: &str, at: usize) -> usize {
    text[..at].lines().count() + 1
}

/// Every call matching `call` in the views, its argument at `index` checked against `scale`;
/// `applies` picks which written sizes the scale governs.
fn off_scale(
    call: &str,
    index: usize,
    scale: &[f32],
    applies: impl Fn(f32) -> bool,
) -> Vec<String> {
    let call = regex::Regex::new(call).unwrap();
    let mut found = Vec::new();
    for (name, text) in views() {
        for m in call.find_iter(&text) {
            let Some(argument) = arguments(&text, m.end() - 1).get(index).copied() else {
                continue;
            };
            for size in written(argument) {
                if applies(size) && !scale.contains(&size) {
                    found.push(format!("{name}:{}: {size}", line(&text, m.start())));
                }
            }
        }
    }
    found
}

/// Text is 12 caption, 13 control, 14 body, 15 card title, 20 section title and 32 for a hero
/// figure. The first-run pages (`onboarding.rs`) are the app's one poster and set their own.
#[test]
fn text_sizes_come_from_the_type_scale() {
    let found: Vec<_> = off_scale(
        r"\bfont\(",
        1,
        &[12.0, 13.0, 14.0, 15.0, 20.0, 32.0],
        |_| true,
    )
    .into_iter()
    .filter(|site| !site.starts_with("onboarding.rs") && !site.starts_with("onboarding/"))
    .collect();
    assert!(
        found.is_empty(),
        "text off the type scale:\n{}",
        found.join("\n")
    );
}

/// Icons are 14, 16, 20 and 24; a key's own glyph is 13, 15 or 16 for its three sizes.
#[test]
fn icons_come_from_the_icon_scale() {
    let found = off_scale(
        r"\bicon\(",
        1,
        &[13.0, 14.0, 15.0, 16.0, 20.0, 24.0],
        |_| true,
    );
    assert!(
        found.is_empty(),
        "icons off the icon scale:\n{}",
        found.join("\n")
    );
}

/// Controls are 24, 28, 32 or 36 high: an icon key's side, and any height from a small key's
/// to a touch key's. Rows and tracks outside that band (a 44pt list row, a 4pt bar) are their
/// component's own business.
#[test]
fn control_heights_come_from_the_control_scale() {
    let scale = [24.0, 28.0, 32.0, 36.0];
    let mut found = off_scale(r"\bicon_button(?:_off)?(?:_corner)?\(", 3, &scale, |_| true);
    found.extend(off_scale(r"\.(h|min_h)\(", 0, &scale, |size| {
        (22.0..=40.0).contains(&size)
    }));
    assert!(
        found.is_empty(),
        "control heights off the control scale:\n{}",
        found.join("\n")
    );
}

/// Every dropdown across all views (including `onboarding.rs`) hangs on the menu glass
/// (`select_menu` / `select_field` / `hung_menu`), never a bare `rune_kit::Select` whose own
/// opaque list breaks the theme.
#[test]
fn views_never_construct_bare_rune_kit_select() {
    fn matching_brace(text: &str, open: usize) -> Option<usize> {
        let mut depth = 0usize;
        for (i, ch) in text[open..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(open + i);
                    }
                }
                _ => {}
            }
        }
        None
    }

    let select_direct = regex::Regex::new(r"\brune_kit::Select\b").unwrap();
    let select_group = regex::Regex::new(r"\brune_kit::\{").unwrap();
    let select_ident = regex::Regex::new(r"\bSelect\b").unwrap();
    let select_new = regex::Regex::new(r"\bSelect::new\(").unwrap();
    let mut found = Vec::new();
    for (name, text) in views() {
        let code = mask_rust_literals(&text);
        for m in select_new
            .find_iter(&code)
            .chain(select_direct.find_iter(&code))
        {
            found.push(format!("{name}:{}", line(&code, m.start())));
        }
        for m in select_group.find_iter(&code) {
            let open = m.end() - 1;
            let Some(close) = matching_brace(&code, open) else {
                continue;
            };
            if let Some(hit) = select_ident.find(&code[open + 1..close]) {
                found.push(format!("{name}:{}", line(&code, open + 1 + hit.start())));
            }
        }
    }
    found.sort();
    found.dedup();
    assert!(
        found.is_empty(),
        "bare rune_kit::Select in views (use select_menu / select_field instead):\n{}",
        found.join("\n")
    );
}

fn chain_calls_method(code: &str, mut cursor: usize, matches_method: fn(&str) -> bool) -> bool {
    while cursor < code.len() {
        let rest = &code[cursor..];
        cursor += rest.len() - rest.trim_start().len();
        if !code[cursor..].starts_with('.') {
            break;
        }
        cursor += 1;
        let method_start = cursor;
        while cursor < code.len()
            && (code.as_bytes()[cursor].is_ascii_alphanumeric() || code.as_bytes()[cursor] == b'_')
        {
            cursor += 1;
        }
        let method = &code[method_start..cursor];
        if matches_method(method) {
            return true;
        }
        let after = &code[cursor..];
        cursor += after.len() - after.trim_start().len();
        if code[cursor..].starts_with('(') {
            let Some(arg_close) = matching_close(code, cursor) else {
                break;
            };
            cursor = arg_close + 1;
        }
    }
    false
}

fn statement_end(code: &str, from: usize) -> usize {
    let mut paren = 0usize;
    let mut brace = 0usize;
    let mut bracket = 0usize;
    for (i, ch) in code[from..].char_indices() {
        match ch {
            '(' => paren += 1,
            ')' => paren = paren.saturating_sub(1),
            '{' => brace += 1,
            '}' => brace = brace.saturating_sub(1),
            '[' => bracket += 1,
            ']' => bracket = bracket.saturating_sub(1),
            ';' if paren == 0 && brace == 0 && bracket == 0 => return from + i + 1,
            _ => {}
        }
    }
    code.len()
}

fn find_choices_lines_calling(text: &str, matches_method: fn(&str) -> bool) -> Vec<usize> {
    let code = mask_rust_literals(text);
    let call = regex::Regex::new(r"(?:\b(?:tabs|panels)::)?\bchoices(?:_in)?\(").unwrap();
    let fn_head = regex::Regex::new(r"(?m)^(    )?(pub(\([^)]*\))? )?fn \w+").unwrap();
    let let_lhs = regex::Regex::new(
        r"let\s+(?:mut\s+)?([a-zA-Z_]\w*)(?:\s*:\s*[^=]+)?\s*=\s*(?:[a-zA-Z_]\w*::\s*)*$",
    )
    .unwrap();
    let let_prefix = regex::Regex::new(r"\blet\s+(?:mut\s+)?$").unwrap();
    let mut fn_starts: Vec<usize> = fn_head.find_iter(&code).map(|m| m.start()).collect();
    fn_starts.push(code.len());
    let mut found = Vec::new();

    for m in call.find_iter(&code) {
        if code[..m.start()].trim_end().ends_with("fn") {
            continue;
        }
        let open = m.end() - 1;
        if arguments(&code, open).len() != 3 {
            continue;
        }
        let Some(close) = matching_close(&code, open) else {
            continue;
        };
        let mut matched = chain_calls_method(&code, close + 1, matches_method);
        if !matched {
            let fn_idx = fn_starts
                .partition_point(|&s| s <= m.start())
                .saturating_sub(1);
            let fn_start = fn_starts[fn_idx];
            let fn_end = fn_starts.get(fn_idx + 1).copied().unwrap_or(code.len());
            let stmt_start = code[fn_start..m.start()]
                .rfind([';', '{'])
                .map_or(fn_start, |i| fn_start + i + 1);
            let prefix = &code[stmt_start..m.start()];
            if let Some(cap) = let_lhs.captures(prefix) {
                let var = &cap[1];
                let tail = &code[close + 1..fn_end];
                let rebind = regex::Regex::new(&format!(r"\blet\s+(?:mut\s+)?{var}\b")).unwrap();
                let scope_end = rebind
                    .find(tail)
                    .map_or(tail.len(), |rm| statement_end(tail, rm.start()));
                let scope = &tail[..scope_end];
                let var_use = regex::Regex::new(&format!(r"\b{var}\b")).unwrap();
                for um in var_use.find_iter(scope) {
                    let before = scope[..um.start()].trim_end();
                    if before.ends_with('.')
                        || before.ends_with("::")
                        || let_prefix.is_match(before)
                    {
                        continue;
                    }
                    if chain_calls_method(scope, um.end(), matches_method) {
                        matched = true;
                        break;
                    }
                }
            }
        }
        if matched {
            found.push(line(&code, m.start()));
        }
    }
    found
}

fn find_stretched_choices_lines(text: &str) -> Vec<usize> {
    find_choices_lines_calling(text, |method| matches!(method, "w_full" | "grow"))
}

fn find_flex_wrapped_choices_lines(text: &str) -> Vec<usize> {
    find_choices_lines_calling(text, |method| method == "flex_wrap")
}

/// A `tabs::choices(...)` segmented strip is a content-sized capsule (vertical `col()` callers
/// keep it compact with `.self_start()`); stretching it with `.w_full()` or `.grow(...)`
/// produces a full-width dark bar across the panel instead of a content-sized capsule.
#[test]
fn tabs_choices_never_stretched_full_width() {
    let mut found = Vec::new();
    for (name, text) in views() {
        for lineno in find_stretched_choices_lines(&text) {
            found.push(format!("{name}:{lineno}"));
        }
    }
    assert!(
        found.is_empty(),
        "tabs::choices(...) must not be stretched with .w_full() or .grow():\n{}",
        found.join("\n")
    );
}

/// Every `tabs::choices(...)` segmented strip stays on a single horizontal line (responsive
/// strips collapse to glyphs via `tabs::named` and dynamic strips scroll via `.scroll_x()`);
/// chaining `.flex_wrap()` onto the track splits a capsule strip across multiple ragged rows.
#[test]
fn tabs_choices_strips_never_flex_wrap() {
    let mut found = Vec::new();
    for (name, text) in views() {
        if !name.starts_with("view/") {
            continue;
        }
        for lineno in find_flex_wrapped_choices_lines(&text) {
            found.push(format!("{name}:{lineno}"));
        }
    }
    assert!(
        found.is_empty(),
        "tabs::choices(...) strips must never chain .flex_wrap():\n{}",
        found.join("\n")
    );
}

#[test]
fn tabs_choices_guardrail_catches_chained_vars_and_ignores_fields_and_rebindings() {
    let bad = concat!(
        "fn chained_and_typed(k: &Kit) -> El {\n",
        "    let strip: El = tabs::choices(k, \"a\", \"b\");\n",
        "    let strip = strip.px(4.0).w_full();\n",
        "    strip\n",
        "}\n",
        "fn wrapped_chain(k: &Kit) -> El {\n",
        "    let mut strip = tabs::choices(k, \"c\", \"d\");\n",
        "    strip = strip.child(el()).grow(1.0);\n",
        "    strip\n",
        "}\n",
    );
    assert_eq!(
        find_stretched_choices_lines(bad),
        vec![
            line(bad, bad.find(r#"tabs::choices(k, "a""#).unwrap()),
            line(bad, bad.find(r#"tabs::choices(k, "c""#).unwrap()),
        ]
    );

    let ok = concat!(
        "fn field_and_shadowing(k: &Kit, foo: Foo) -> El {\n",
        "    let tabs = tabs::choices(k, \"a\", \"b\");\n",
        "    let _ = foo.tabs.w_full();\n",
        "    let tabs = row().child(tabs);\n",
        "    tabs.w_full()\n",
        "}\n",
    );
    assert!(
        find_stretched_choices_lines(ok).is_empty(),
        "field access and shadowed rebinding must not trigger"
    );
}

/// "Every component has the one focus ring": a function that makes something focusable gives
/// it `theme::focus_ring` (or builds on a piece that does), so nothing falls back to the
/// framework's own ring, which is thicker and in the system's colour, not the theme's.
#[test]
fn everything_focusable_wears_the_one_focus_ring() {
    let function = regex::Regex::new(r"(?m)^(    )?(pub(\([^)]*\))? )?fn \w+").unwrap();
    let focusable = regex::Regex::new(r"\.focusable\(").unwrap();
    let ring = regex::Regex::new(
        r"focus_halo|focus_ring|list_row::|\bstates(?:_with_corner)?\(|\bpressable(?:_with_corner)?\(|\bboxed\(",
    )
    .unwrap();
    let mut found = Vec::new();
    for (name, text) in views() {
        let mut starts: Vec<usize> = function.find_iter(&text).map(|m| m.start()).collect();
        starts.push(text.len());
        for pair in starts.windows(2) {
            let body = &text[pair[0]..pair[1]];
            let makes = focusable
                .find_iter(body)
                .any(|m| !body[m.end()..].starts_with("false)"));
            if makes && !ring.is_match(body) {
                found.push(format!("{name}:{}", line(&text, pair[0])));
            }
        }
    }
    assert!(
        found.is_empty(),
        "focusable without the focus ring, in the functions at:\n{}",
        found.join("\n")
    );
}

/// What Genmubot UI rules out so the app does not look like every AI app: the violet-to-blue-
/// to-pink wash (its three stops, anywhere in the source), the Inter typeface, and slanted
/// type set by the interface itself (`theme.rs` included: the tokens are where it would start).
#[test]
fn the_generic_ai_look_stays_out() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut found = Vec::new();
    let mut sources = views();
    sources.push((
        "theme.rs".into(),
        std::fs::read_to_string(root.join("src/theme.rs")).unwrap(),
    ));
    for (name, text) in sources {
        let lower = text.to_lowercase();
        for stop in ["8f7bff", "4c99f8", "f486aa"] {
            if lower.contains(stop) {
                found.push(format!("{name}: the aurora stop #{stop}"));
            }
        }
        if text.contains("\"Inter\"") || text.contains("Inter Variable") {
            found.push(format!("{name}: the Inter typeface"));
        }
        // Facts side by side stand a wide space apart; the exceptions read a server's or a card's text.
        let parses = [
            "desktop/",
            "view/source_card.rs",
            "fixtures",
            "app_spec",
            "ui_tests/",
        ];
        for (at, code) in text.lines().enumerate() {
            let code = code.trim_start();
            if code.starts_with("//") {
                continue;
            }
            if code.contains(" · ") && !parses.iter().any(|skip| name.starts_with(skip)) {
                found.push(format!("{name}:{}: facts joined with a dot", at + 1));
            }
            if code.contains("icons::SPARKLES") {
                found.push(format!("{name}:{}: the sparkles mark", at + 1));
            }
        }
        if text.contains("FontStyle::Italic") || text.contains(".italic(") {
            found.push(format!("{name}: slanted interface type"));
        }
    }
    for entry in std::fs::read_dir(root.join("assets/fonts")).unwrap() {
        let file = entry.unwrap().file_name().to_string_lossy().into_owned();
        if file.to_lowercase().starts_with("inter") {
            found.push(format!("assets/fonts/{file}: the Inter typeface"));
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[test]
fn a_written_size_is_told_from_a_factor_or_a_bound() {
    assert_eq!(written(" 12.0"), [12.0]);
    assert_eq!(written("if hero { 32.0 } else { 20.0 }"), [32.0, 20.0]);
    assert!(written("size * 0.79").is_empty());
    assert!(written("natural.min(height.max(30.0))").is_empty());
    assert!(written("GLYPH").is_empty());
    assert_eq!(
        arguments("f(a, g(b, c), [d, e])", 1),
        ["a", " g(b, c)", " [d, e]"]
    );
}

/// What a pointer or a choice paints comes from the theme: `hover_fill` over anything clear,
/// `key_hover` over a key, `ghost_hover` over a ghost key, `chosen` for the chosen one. A grey or
/// an accent mixed by hand in a `.hover(`, or the chosen accent written into a fill, is a state
/// colour off the theme. A danger or a link's own ink is its own colour and stays.
#[test]
fn hover_and_chosen_come_from_the_theme() {
    let call = regex::Regex::new(r"\.(hover(?:_fill)?|fill)\(").unwrap();
    let hand = [
        "tint(",
        "neutral_25(",
        "lifted_fill(",
        "text_base.alpha(",
        "text_weak.alpha(",
        "accent.alpha(",
        "WHITE.alpha(",
        "BLACK.alpha(",
    ];
    let mut off = Vec::new();
    for (name, text) in views() {
        for m in call.find_iter(&text) {
            let open = m.end() - 1;
            let mut depth = 0;
            let mut close = open;
            for (i, ch) in text[open..].char_indices() {
                match ch {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            close = open + i;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let arg = &text[open + 1..close];
            let line = text[..m.start()].lines().count();
            let hover = m.as_str().starts_with(".hover");
            if (hover && hand.iter().any(|h| arg.contains(h))) || arg.contains("accent.alpha(0.24)")
            {
                off.push(format!("{name}:{line} {}{arg})", m.as_str()));
            }
        }
    }
    assert!(
        off.is_empty(),
        "state colours off the theme:\n{}",
        off.join("\n")
    );
}

/// The accent itself is a fill, and a pale one sits close to light paper, so words or a glyph
/// drawn in it fade out. Ink on the page is `text_accent` or `icon_accent`, which keep 4.5:1;
/// ink on an accent fill is `submit_fg`. Known limit: this sees only a `bg_accent` written inside
/// the `.color(...)` call; one that arrives through a variable, a parameter or a helper's return
/// is not seen (so the widget nodes map a Bot's `accent` tone through `ink`, not `color`).
#[test]
fn the_accent_fill_is_never_ink() {
    let call = regex::Regex::new(r"\.color\(").unwrap();
    let mut off = Vec::new();
    for (name, text) in views() {
        let code = mask_rust_literals(&text);
        for m in call.find_iter(&code) {
            let open = m.end() - 1;
            let Some(close) = matching_close(&code, open) else {
                continue;
            };
            if code[open + 1..close].contains("bg_accent") {
                off.push(format!("{name}:{}", code[..m.start()].lines().count()));
            }
        }
    }
    assert!(
        off.is_empty(),
        "the accent fill as ink:\n{}",
        off.join("\n")
    );
}

/// See-through, the accent is 1.6:1 on the paper, so with increased contrast such a line gives
/// way to one that reaches 3:1 (`theme::accent_line`, `theme::control_line`). Known limit: as
/// above, only an accent written inside the call is seen.
#[test]
fn a_see_through_line_in_the_accent_gives_way_to_increased_contrast() {
    let call = regex::Regex::new(r"\.(border|outline)\(").unwrap();
    let mut off = Vec::new();
    for (name, text) in views() {
        let code = mask_rust_literals(&text);
        for m in call.find_iter(&code) {
            let open = m.end() - 1;
            let Some(close) = matching_close(&code, open) else {
                continue;
            };
            let arg = &code[open + 1..close];
            if arg.contains("_accent.alpha(") && !arg.contains("_line(") {
                off.push(format!("{name}:{}", code[..m.start()].lines().count()));
            }
        }
    }
    assert!(
        off.is_empty(),
        "see-through lines in the accent:\n{}",
        off.join("\n")
    );
}

/// Every row a page or entry is reached by turns its glyph to the Bold Duotone drawing under
/// the pointer and when chosen (`icons::hover_glyph`), so each glyph the settings rail and the
/// entries use has one in `icons::bold`; and no view picks the bold drawing by hand.
#[test]
fn reaching_rows_have_a_bold_face() {
    let read = |path: &str| {
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(path))
            .unwrap()
    };
    let body = |text: &str, head: &str| {
        let start = text.find(head).unwrap();
        let end = start + text[start..].find("\n}\n").unwrap();
        text[start..end].to_owned()
    };
    let pairs = body(&read("view/icons.rs"), "pub fn bold(");
    let glyph = regex::Regex::new(r"&(?:[a-z_]+::)*([A-Z][A-Z0-9_]+)\b").unwrap();
    let mut missing = Vec::new();
    for (file, head) in [
        ("view/panels.rs", "fn settings_entries("),
        ("view/sidebar.rs", "pub(super) fn entry_icon("),
    ] {
        for name in glyph.captures_iter(&body(&read(file), head)) {
            let name = &name[1];
            let paired = regex::Regex::new(&format!(r"\(&(?:[a-z_]+::)*{name}, &")).unwrap();
            if name != "PAGE" && !paired.is_match(&pairs) {
                missing.push(format!("{file}: {name}"));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "no Bold Duotone drawing:\n{}",
        missing.join("\n")
    );
    let by_hand: Vec<String> = views()
        .into_iter()
        .filter(|(name, text)| name != "view/icons.rs" && text.contains("icons::bold("))
        .map(|(name, _)| name)
        .collect();
    assert!(
        by_hand.is_empty(),
        "bold picked by hand, not hover_glyph: {by_hand:?}"
    );
}

/// Covers only keys built directly as `theme::Button::new(tr(..))` with the Cancel, Skip or
/// Later label: each such builder chain must set the Ghost look `confirm_dialog` gives its Cancel
/// (`ButtonVariant::Ghost` or `.danger_ghost()`). Keys made through the `button`/`ghost` helpers,
/// or with any other label, are not checked.
#[test]
fn dismiss_buttons_built_by_hand_are_ghost() {
    let mut found = Vec::new();
    for (name, text) in views() {
        for label in ["取消", "跳过", "稍后"] {
            for (at, call) in text.match_indices(&format!("Button::new(tr(\"{label}\"))")) {
                let end = text[at..].find(".build(").map_or(text.len(), |n| at + n);
                let chain = &text[at..end];
                if !chain.contains("ButtonVariant::Ghost") && !chain.contains(".danger_ghost()") {
                    found.push(format!("{name}:{}: {call}", line(&text, at)));
                }
            }
        }
    }
    assert!(
        found.is_empty(),
        "dismiss keys without the Ghost look:\n{}",
        found.join("\n")
    );
}

/// Replaces `//` line comments, nested `/* ... */` block comments, strings (including raw
/// `r#"..."#`, `br#"..."#`, `cr#"..."#` literals), and character literals with spaces while
/// keeping newlines intact so line numbers stay accurate when scanning Rust expressions.
fn mask_rust_literals(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '/' && chars.get(i + 1) == Some(&'/') {
            while i < chars.len() && chars[i] != '\n' {
                out.push(' ');
                i += 1;
            }
            continue;
        }
        if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
            let mut depth = 1usize;
            out.push_str("  ");
            i += 2;
            while i < chars.len() && depth > 0 {
                if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                    depth += 1;
                    out.push_str("  ");
                    i += 2;
                } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    out.push_str("  ");
                    i += 2;
                } else {
                    out.push(if chars[i] == '\n' { '\n' } else { ' ' });
                    i += 1;
                }
            }
            continue;
        }
        let prev_is_ident = i > 0 && (chars[i - 1].is_ascii_alphanumeric() || chars[i - 1] == '_');
        if !prev_is_ident {
            let r_pos = if chars[i] == 'r' {
                Some(i)
            } else if matches!(chars[i], 'b' | 'c') && chars.get(i + 1) == Some(&'r') {
                Some(i + 1)
            } else {
                None
            };
            if let Some(r_pos) = r_pos {
                let mut j = r_pos + 1;
                let mut hashes = 0usize;
                while chars.get(j) == Some(&'#') {
                    hashes += 1;
                    j += 1;
                }
                if chars.get(j) == Some(&'"') {
                    j += 1;
                    for _ in i..j {
                        out.push(' ');
                    }
                    i = j;
                    while i < chars.len() {
                        let ch = chars[i];
                        out.push(if ch == '\n' { '\n' } else { ' ' });
                        i += 1;
                        if ch == '"' && (0..hashes).all(|k| chars.get(i + k) == Some(&'#')) {
                            for _ in 0..hashes {
                                out.push(' ');
                            }
                            i += hashes;
                            break;
                        }
                    }
                    continue;
                }
            }
        }
        if chars[i] == '\'' {
            if chars.get(i + 1) == Some(&'\\') {
                let mut k = i + 2;
                if k < chars.len() {
                    k += 1;
                    while k < chars.len() && chars[k] != '\'' && chars[k] != '\n' && k - i <= 12 {
                        k += 1;
                    }
                    if chars.get(k) == Some(&'\'') {
                        for _ in i..=k {
                            out.push(' ');
                        }
                        i = k + 1;
                        continue;
                    }
                }
            } else if chars.get(i + 1).is_some_and(|c| *c != '\n')
                && chars.get(i + 2) == Some(&'\'')
            {
                out.push_str("   ");
                i += 3;
                continue;
            }
        }
        if chars[i] == '"' {
            out.push(' ');
            i += 1;
            while i < chars.len() {
                let ch = chars[i];
                out.push(if ch == '\n' { '\n' } else { ' ' });
                i += 1;
                if ch == '\\' && i < chars.len() {
                    let esc = chars[i];
                    out.push(if esc == '\n' { '\n' } else { ' ' });
                    i += 1;
                } else if ch == '"' {
                    break;
                }
            }
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

#[test]
fn mask_rust_literals_handles_raw_strings_and_nested_block_comments() {
    let src = concat!(
        "let urls = Regex::new(r#\"https?://[^\\s<>\"]+\"#).unwrap();\n",
        "let raw0 = r\"plain\";\n",
        "let raw2 = r##\"inner \"# quote\"##;\n",
        "let bytes = br#\"bytes \" inside\"#;\n",
        "let cstr = cr#\"cstr \" inside\"#;\n",
        "let r#type = 1;\n",
        "/* outer /* \" nested */ \" still comment */\n",
        "let row = el().focusable(true);\n",
    );
    let masked = mask_rust_literals(src);
    assert_eq!(masked.lines().count(), src.lines().count());
    assert!(
        masked.contains("let r#type = 1;"),
        "raw identifier must remain intact:\n{masked}"
    );
    assert!(
        masked.contains("let row = el().focusable(true);"),
        "code after raw strings and nested block comments must remain intact:\n{masked}"
    );
    assert!(!masked.contains("https?://"));
    assert!(!masked.contains("still comment"));
    assert!(!masked.contains("inner"));
    assert!(!masked.contains("bytes \" inside"));
    assert!(!masked.contains("cstr \" inside"));
}

/// Matching closing `)` byte offset for an opening `(` at `open`.
fn matching_close(text: &str, open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (i, ch) in text[open..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Every `tabs::choices(...)` strip owns its concentric capsule track (`padding: 2pt`,
/// `radius: HEIGHT/2 + INSET`); overriding `radius` directly on a `choices(...)` chain breaks
/// concentricity with its `PILL` tab items.
#[test]
fn tabs_choices_never_overrides_track_radius() {
    let call = regex::Regex::new(r"(?:\btabs::)?\bchoices\(").unwrap();
    let mut found = Vec::new();
    for (name, text) in views() {
        let masked = mask_rust_literals(&text);
        for m in call.find_iter(&masked) {
            let Some(close) = matching_close(&masked, m.end() - 1) else {
                continue;
            };
            let mut cursor = close + 1;
            while cursor < masked.len() {
                let rest = &masked[cursor..];
                let trimmed = rest.trim_start();
                cursor += rest.len() - trimmed.len();
                if !masked[cursor..].starts_with('.') {
                    break;
                }
                cursor += 1;
                let method_start = cursor;
                while cursor < masked.len()
                    && (masked.as_bytes()[cursor].is_ascii_alphanumeric()
                        || masked.as_bytes()[cursor] == b'_')
                {
                    cursor += 1;
                }
                let method = &masked[method_start..cursor];
                if method == "radius" {
                    found.push(format!("{name}:{}", line(&masked, m.start())));
                    break;
                }
                let after_method = &masked[cursor..];
                let ws = after_method.len() - after_method.trim_start().len();
                cursor += ws;
                if masked[cursor..].starts_with('(') {
                    let Some(arg_close) = matching_close(&masked, cursor) else {
                        break;
                    };
                    cursor = arg_close + 1;
                }
            }
        }
    }
    assert!(
        found.is_empty(),
        "tabs::choices(...) must keep its concentric capsule track radius:\n{}",
        found.join("\n")
    );
}

/// Tightens `everything_focusable_wears_the_one_focus_ring` from whole-function granularity to
/// each individual `.focusable(...)` element expression, catching leaks like an unwrapped link
/// inside a function that happens to render another focus-ringed control.
#[test]
fn element_level_focusable_has_focus_ring() {
    let function = regex::Regex::new(r"(?m)^(    )?(pub(\([^)]*\))? )?fn \w+").unwrap();
    let focusable = regex::Regex::new(r"\.focusable\(").unwrap();
    let ring = regex::Regex::new(
        r"focus_halo|focus_ring|list_row::|\blist_row\(|\bstates(?:_with_corner)?\(|\bpressable(?:_with_corner)?\(|\bboxed\(",
    )
    .unwrap();
    let ring_wrapper = regex::Regex::new(
        r"(?:focus_ring|states(?:_with_corner)?|pressable(?:_with_corner)?|boxed|list_row)\s*$",
    )
    .unwrap();
    let pass_through = regex::Regex::new(r"(?:raise_on|raised_on|raise)\s*$").unwrap();
    let binding =
        regex::Regex::new(r"^\s*(?:let\s+(?:mut\s+)?)?([a-zA-Z_]\w*)\s*(?::[^=]+)?=").unwrap();
    let let_stmt =
        regex::Regex::new(r"\blet\s+(?:mut\s+)?([a-zA-Z_]\w*)\s*(?::[^=]+)?=([^;]+);").unwrap();
    let halo_let =
        regex::Regex::new(r"\blet\s+(?:mut\s+)?([a-zA-Z_]\w*)\s*=\s*[^;]*\.focus_halo\(").unwrap();

    let enclosing_paren = |body: &str, pos: usize| -> Option<usize> {
        let mut depth = 0usize;
        for (i, ch) in body[..pos].char_indices().rev() {
            match ch {
                ')' | ']' | '}' => depth += 1,
                '(' | '[' | '{' => {
                    if depth == 0 {
                        return (ch == '(').then_some(i);
                    }
                    depth -= 1;
                }
                _ => {}
            }
        }
        None
    };

    let stmt_bounds = |body: &str, pos: usize| -> (usize, usize) {
        let mut depth = 0usize;
        let mut start = 0;
        for (i, ch) in body[..pos].char_indices().rev() {
            match ch {
                ')' | ']' | '}' => depth += 1,
                '(' | '[' | '{' => {
                    if depth == 0 {
                        start = i + 1;
                        break;
                    }
                    depth -= 1;
                }
                ';' | ',' if depth == 0 => {
                    start = i + 1;
                    break;
                }
                _ => {}
            }
        }
        let mut depth = 0usize;
        let mut end = body.len();
        for (i, ch) in body[pos..].char_indices() {
            match ch {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => {
                    if depth == 0 {
                        end = pos + i;
                        break;
                    }
                    depth -= 1;
                }
                ';' | ',' if depth == 0 => {
                    end = pos + i;
                    break;
                }
                _ => {}
            }
        }
        (start, end)
    };

    let mut found = Vec::new();
    for (name, text) in views() {
        let masked = mask_rust_literals(&text);
        let mut starts: Vec<usize> = function.find_iter(&masked).map(|m| m.start()).collect();
        starts.push(masked.len());
        for pair in starts.windows(2) {
            let body = &masked[pair[0]..pair[1]];
            for m in focusable.find_iter(body) {
                if body[m.end()..].starts_with("false)") {
                    continue;
                }
                let (es, ee) = stmt_bounds(body, m.start());
                let expr = &body[es..ee];
                if ring.is_match(expr) {
                    continue;
                }
                let mut covered = false;
                let mut cursor = m.start();
                for _ in 0..3 {
                    let Some(paren) = enclosing_paren(body, cursor) else {
                        break;
                    };
                    if ring_wrapper.is_match(&body[..paren]) {
                        covered = true;
                        break;
                    }
                    if pass_through.is_match(&body[..paren])
                        && let Some(close) = matching_close(body, paren)
                    {
                        let (_, chain_end) = stmt_bounds(body, close + 1);
                        if body[close + 1..chain_end].contains("focus_halo") {
                            covered = true;
                            break;
                        }
                    }
                    cursor = paren;
                }
                if covered {
                    continue;
                }
                if let Some(cap) = binding.captures(expr) {
                    let mut vars = vec![cap[1].to_owned()];
                    let rest = &body[ee..];
                    for lm in let_stmt.captures_iter(rest) {
                        let rhs = &lm[2];
                        if vars.iter().any(|v| {
                            regex::Regex::new(&format!(r"\b{v}\b"))
                                .unwrap()
                                .is_match(rhs)
                        }) {
                            vars.push(lm[1].to_owned());
                        }
                    }
                    if vars.iter().any(|v| {
                        regex::Regex::new(&format!(
                            r"(?:focus_ring|states(?:_with_corner)?|pressable(?:_with_corner)?|boxed)\([^;]*\b{v}\b|\b{v}\b[^;]*\.focus_halo\("
                        ))
                        .unwrap()
                        .is_match(rest)
                    }) {
                        continue;
                    }
                }
                if halo_let.captures_iter(&body[..es]).any(|cap| {
                    regex::Regex::new(&format!(r"\b{}\b", &cap[1]))
                        .unwrap()
                        .is_match(expr)
                }) {
                    continue;
                }
                found.push(format!("{name}:{}", line(&masked, pair[0] + m.start())));
            }
        }
    }
    assert!(
        found.is_empty(),
        "focusable element missing a focus ring:\n{}",
        found.join("\n")
    );
}

/// Replaces CSS `/* ... */` comments with spaces while keeping newlines intact so line numbers
/// stay accurate when scanning CSS declarations.
fn strip_css_comments(css: &str) -> String {
    let chars: Vec<char> = css.chars().collect();
    let mut out = String::with_capacity(css.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
            out.push_str("  ");
            i += 2;
            while i < chars.len() {
                if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                    out.push_str("  ");
                    i += 2;
                    break;
                }
                out.push(if chars[i] == '\n' { '\n' } else { ' ' });
                i += 1;
            }
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// WebView document & code preview assets obey the same reduced-motion bottom line and radius
/// scale (`0 / 4 / 6 / 8 / 12 / 16px` + `999px`) as native Rune views.
#[test]
fn document_assets_follow_motion_and_radius_scales() {
    let docs_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/documents");
    let viewer_css = std::fs::read_to_string(docs_dir.join("viewer.css")).unwrap();
    let code_preview_css = std::fs::read_to_string(docs_dir.join("code_preview.css")).unwrap();
    let viewer_js = std::fs::read_to_string(docs_dir.join("viewer_enhanced.js")).unwrap();

    assert!(
        viewer_css.contains("@media (prefers-reduced-motion: reduce)"),
        "viewer.css must pause animations and transitions under prefers-reduced-motion: reduce"
    );
    assert!(
        code_preview_css.contains("@media (prefers-reduced-motion: reduce)"),
        "code_preview.css must disable transitions under prefers-reduced-motion: reduce"
    );
    let smooth_literal = regex::Regex::new(r#"["']smooth["']"#).unwrap();
    let raw_smooth = regex::Regex::new(r#"behavior\s*:\s*["']smooth["']"#).unwrap();
    if smooth_literal.is_match(&viewer_js) {
        assert!(
            viewer_js.contains("prefers-reduced-motion"),
            "viewer_enhanced.js must check prefers-reduced-motion before smooth scrolling"
        );
    }
    assert!(
        !raw_smooth.is_match(&viewer_js),
        "viewer_enhanced.js must route smooth scrolling through the reduced-motion helper"
    );

    let radius_decl =
        regex::Regex::new(r"(?i)border(?:-(?:top|bottom)-(?:left|right))?-radius\s*:\s*([^;{}]+)")
            .unwrap();
    let token = regex::Regex::new(r"^(?:0|var\(--ui-radius-(?:xs|sm|md|lg|pill)\))$").unwrap();
    let mut bad = Vec::new();
    for (file, css) in [
        ("viewer.css", viewer_css.as_str()),
        ("documents.rs", include_str!("documents.rs")),
        ("code_preview.css", code_preview_css.as_str()),
    ] {
        let cleaned = strip_css_comments(css);
        for decl in radius_decl.captures_iter(&cleaned) {
            let full = decl.get(0).unwrap();
            if !decl[1].split_whitespace().all(|part| token.is_match(part)) {
                bad.push(format!(
                    "{file}:{}: {}",
                    line(&cleaned, full.start()),
                    full.as_str().trim()
                ));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "off-scale CSS border-radius in document assets:\n{}",
        bad.join("\n")
    );
}

/// Panel headers (`bot-panel`, widget panes) and `dialog_sheet` headers keep their trailing
/// `radius::MD` (8pt) icon keys concentric (`R_outer - inset == radius::MD`) across Flow (12pt),
/// Solid (12pt), and Clay (16pt).
#[test]
fn panel_and_dialog_headers_run_concentric_across_all_three_looks() {
    use crate::{fixtures, model::State, theme};
    use rune::{Env, Runtime};

    for mode in ["flow", "solid", "clay"] {
        let mut s = State {
            fixture: true,
            ready: true,
            glass_mode: mode.into(),
            ..State::default()
        };
        fixtures::shelf(&mut s);
        let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
        for _ in 0..3 {
            rt.frame(0.0);
        }
        rt.settle_all();
        rt.frame(0.0);

        let panel_corner = theme::corner(&rt.state, 1);
        let [px, py, pw, _] = rt.presented("bot-panel").expect("bot-panel").0;
        let [kx, ky, kw, _] = rt
            .presented("sidebar-minimize")
            .expect("sidebar-minimize")
            .0;
        let right_inset = (px + pw) - (kx + kw);
        let top_inset = ky - py;
        assert!(
            (panel_corner - right_inset - theme::radius::MD).abs() < 0.5,
            "{mode}: bot-panel right inset {right_inset} vs outer {panel_corner}"
        );
        assert!(
            (panel_corner - top_inset - theme::radius::MD).abs() < 0.5,
            "{mode}: bot-panel top inset {top_inset} vs outer {panel_corner}"
        );

        rt.update(|s, _| {
            crate::view::sidebar::open_new_bot(s);
        });
        for _ in 0..3 {
            rt.frame(0.0);
        }
        rt.settle_all();
        rt.frame(0.0);

        let dialog_corner = theme::corner(&rt.state, 5);
        let [dx, dy, dw, _] = rt
            .presented("settings-page-header")
            .expect("settings-page-header")
            .0;
        let [cx, cy, cw, _] = rt.presented("panel-close").expect("panel-close").0;
        let d_right = (dx + dw) - (cx + cw);
        let d_top = cy - dy;
        assert!(
            (dialog_corner - d_right - theme::radius::MD).abs() < 0.5,
            "{mode}: dialog right inset {d_right} vs outer {dialog_corner}"
        );
        assert!(
            (dialog_corner - d_top - theme::radius::MD).abs() < 0.5,
            "{mode}: dialog top inset {d_top} vs outer {dialog_corner}"
        );
    }
}

/// Single-row composer capsule pads its circular end keys symmetrically on all sides, and
/// nested controls inside `MD` (8pt) cards step down to `XS` (4pt) (`8 - 4 = 4`).
#[test]
fn composer_capsule_and_nested_card_keys_follow_concentric_steps() {
    use crate::{fixtures, model::State, theme};
    use rune::{Env, Runtime};

    let mut s = State {
        fixture: true,
        ready: true,
        ..State::default()
    };
    fixtures::shelf(&mut s);
    let mut rt = Runtime::new(s, crate::view::view, (1180.0, 800.0), Env::new(false, 1.0));
    for _ in 0..3 {
        rt.frame(0.0);
    }
    rt.settle_all();
    rt.frame(0.0);

    let [bx, by, _, bh] = rt.presented("composer").expect("composer").0;
    let [ax, ay, _, ah] = rt.presented("composer-plus").expect("composer-plus").0;
    let left_pad = ax - bx;
    let top_pad = ay - by;
    let bottom_pad = (by + bh) - (ay + ah);
    assert!(
        (left_pad - top_pad).abs() < 0.5 && (top_pad - bottom_pad).abs() < 0.5,
        "single-row composer capsule must pad circular left key concentrically: left={left_pad}, top={top_pad}, bottom={bottom_pad}"
    );

    let k = theme::with_system(&rt.state, false);
    let toast = crate::view::parts::toast(&k, "test-toast", "Failed", |_| {});
    assert_eq!(toast.vis.radii(), [theme::radius::MD; 4]);
    let keys = toast.children.last().expect("toast keys");
    let close = keys.children.last().expect("toast close key");
    assert_eq!(close.vis.radii(), [theme::radius::XS; 4]);
}
