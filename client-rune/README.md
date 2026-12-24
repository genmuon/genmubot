# Rune client

The Rune client is the only workbench. Its fonts, robot drawings and translations are
bundled locally. The Rust server, database and execution APIs remain the backend.

## Build and inspect

```sh
cargo build --locked --manifest-path server/Cargo.toml --bins
cargo test --manifest-path client-core/Cargo.toml --locked
cargo test --manifest-path client-rune/Cargo.toml --locked
cargo build --manifest-path client-rune/Cargo.toml --locked

# Synthetic scenes require `--features fixtures` and run without any backend, accounts or network requests.
cargo build --manifest-path client-rune/Cargo.toml --locked --features fixtures
client-rune/target/debug/GenmubotRune --scene chat --snap chat.png --size 1180x800
client-rune/target/debug/GenmubotRune --scene long-chat --snap long-chat.png
client-rune/target/debug/GenmubotRune --scene reply-form --snap reply-form.png --size 390x844
```

To compare desktop CPU frame times, run the following on an idle machine.
Omit `GENMUBOT_BENCH_SCENES` to cover all the registered scenes and stress cases.

```sh
GENMUBOT_BENCH_SCENES=chat,loaded-chat,code-chat,team-roster,folder-500,pulls-200,board-games \
  cargo test --manifest-path client-rune/Cargo.toml --locked --release --lib desktop_frame_budget -- --ignored --test-threads=1 --nocapture
```

Each scene warms up for 12 updates at 1920 × 1080 points and 2× scale. The next
120 updates alternate adding and removing a character in composer state to
force UI work. Each `frame` row reports the scene, mounted elements, median,
p95, p99 and maximum time in milliseconds, and the count over 8.33 ms.
Compare repeated runs on the same machine and build profile. These timings
end before GPU submission. Measure actual presentation intervals separately
in a native window during continuous interaction.

Ordinary launch uses the new `~/.genmubot-rune` profile and loopback port 4438.
Tests can select an absolute `GENMUBOT_RUNE_HOME` and a separate `GENMUBOT_PORT`.
The client rejects the old installed home/data directory, linked data files,
and the standard service ports. The backend must be the exact executable specified
by `GENMUBOT_SERVER`, or the local server build. No existing listener is adopted.
The managed `~/.genmubot-rune-2` and later numbered profiles can only be opened through
account switching in the app. External custom profiles remain available for tests.

Settings › 通用 › 添加账号 signs a second account in beside the first, and 切换 moves the window
between them (`src/desktop/accounts.rs`). Each account keeps its own profile and backend:
`~/.genmubot-rune-2` on the port after the first's, then `-3` and so on. Every signed-in
account's backend runs for as long as the app does, whichever one the window is on.
The startup page also offers the other accounts, so a failed startup can return to one
that is running.

For native UI acceptance with offline model stand-ins:

```sh
python3 client-rune/tests/native-fixture.py \
  --client client-rune/target/debug/GenmubotRune \
  --server target/debug/genmubot \
  --directory /absolute/path/to/new-rune-fixture --port 4429
```

The launcher deliberately excludes installed provider CLIs and credential environment
variables. Its directory must be new or previously marked by the launcher. Its model
responses only prove local protocol integration. They do not prove account login,
real-provider compatibility or production readiness.

## Genmubot UI 规范

### Writing and layout

New screens and changes to old ones follow these. Review checks them; no test does. Older
screens that differ are brought over as they are next changed.

- Cut every word a person can act without. No explanation under a title or a label: a useful
  but secondary one goes in a tooltip (`.help(..)`), and only a consequence that cannot be undone
  stays on the page. State a fact once per page.
- Use the terms in [product terms](../docs/product-terms.md), one per thing, and no code names.
  A button names its action (Create Bot), never Submit, OK or Confirm.
- Do not join words with `·`, `|` or `/`. Set them at the two ends of a row, or 8pt apart with the
  lesser one muted. Screen-reader text uses a comma.
- A title and its subtitle share one line, the subtitle against the far end (`titled` in
  `view.rs`). A long subtitle is cut before the title is. The Bot list keeps
  two lines, as do a mail row, whose sender and subject are both read, and the paragraph on a
  template card.
- No label above a title, no zero-padded numbering, no all caps.
- An input has one label. The line under it is for an error only.
- A form is one card, one field to a row with a line between: the label in a column on the left,
  the control filling the rest (`view::field::field`). A row too narrow for both puts the label
  above. A form in a Bot's reply is laid out the same way.
- The new-bot dialog has no names beside its fields: the face leads it at 112, name and purpose
  say what they are in their own hints, and a select shows its icon and value, with its name in
  the tooltip and for screen readers. The team Bot's is the same, and its two switches keep only
  their names, what they do being in the tooltip. A form of other people's facts (host, port, key) keeps its
  labels, because a filled field no longer shows its hint.
- A file's name is cut in the middle (`truncate_middle`), so its kind still shows; other names
  are cut at the end. An amount or a date is never cut.
- A mark that lies over a picture, such as the pencil on a face, stands on an opaque ground.
- The window toolbar and the side panel share one set of keys: each tab of the panel is a key of the
  toolbar, raised while its tab shows and closing the panel when pressed again. The panel has a title
  and no tabs. The keys stand on one ground, links that lead out on another beside it. Opening the
  panel moves and resizes nothing in the toolbar. With less room it says less and keeps every key.
- A share of a whole in a key is a pie. A ring that is nearly empty reads as still loading.
- A form's primary key stays lit while something is still to fill in. Pressing it goes to the
  first missed field and marks it (`view::field::ask_for`). It is disabled only when pressing it
  could not help: no permission, offline, a wrong value already marked.
- One dominant element and one filled primary key per view. Leave out counts, times, totals and
  share bars nobody can act on. A badge marks an exception, never the normal state.
- Words never stand on the page's or a panel's own background: figures, facts and sections go on
  a card, with the section's heading as the card's first row. A window's title, a list to pick
  from and the time under a message are the exceptions.
- Borders are few and never nested. No coloured left edge, no decorative icon, and no
  `icons::SPARKLES` for AI, skills or memory.
- A row that opens something is pressable across its full width and looks so before hover: a
  chevron at its end, no Manage or View key. What else can be done to it goes in one `···` menu.
- Nothing shifts on load, hover or selection, except a strip of glyphs that opens out the pointed
  one's name inside itself (`tabs::named`). The first load shows one still skeleton in the
  shape of the final layout, then the content. Data already held stays on screen instead.
- A dialog never opens another. Ask inside the same one, open the choice in place, or go to a
  next page with a way back.
- Pages, tabs and filters are kept on the device, so reopening returns to the same place.
- Long lists show the first few and "Show more", except those made for browsing (messages, mail,
  files).
- Charts use straight segments and square marks, and draw isolated points.
- The main content fits a 1180 × 800 window without scrolling. Check a narrow window too.
- When a control goes, its state, API, translations and tests go with it.

### Scales the tests enforce

Corners come from `theme::radius`: Genmubot UI's five steps (4, 6, 8, 12, 16) and the pill.
Every surface follows the scale: the composer and onboarding card are 16, the clay surface 16
and glass panels 12 (`theme::glass_radius`), the action card and stat slab 8 like every card.
A test fails on a view that sets a corner with a bare number.

Only Flow renders glass, including the native material on supported desktop windows.
Solid and Clay use opaque surfaces even for dropdowns, hover cards, bookmarks and held tabs.
Their dialog backdrops dim without blurring. In Flow, settings and dialogs remain opaque.
Each surface ID must be listed in `theme::material`. The active look determines whether that
surface may sample its backdrop.

The Bot list selects a Bot, whether docked or in its own desktop window. Both placements use
the same sidebar and workbench state. Its conversations live in the right panel, under the Bot's
name in Overview. A narrow window opens the same list directly from the right panel key.
The conversation field and other selects share the same 32pt trigger and menu rows.

One colour theme sets every colour of the interface (`theme::THEMES`). A theme is a paper and an
accent; `Tones` derives the page, sheets, words, icons, keys, switches and page light from the
two, at the same lightness in every theme. The light mode (system, dark, light) and the texture
(Flow, Solid, Clay) are separate choices and work with every theme. The owner's own colour makes
a whole theme the same way. Do not add a colour setting for one part of the interface.

Every resting icon is `k.c.icon_base`; `icon_muted` and `icon_faint` are the same colour. An icon
changes colour only with its state: chosen, success, warning, danger, or on a filled key. Brand
marks keep their own colours.

A model provider's mark stands on a tile (`theme::mark_tile`, drawn by `providers::brands::tile`):
a slightly raised rounded square in a shallow rim, its corners continuous and meeting in the middle
of each side like a phone's home screen icon, 22 in a menu or a usage row, 28 in a list and 32 on
a setup card. The number of an answer in a Bot's question stands on the same tile at 20. Nothing
else does; every other icon keeps its own key or none. The small mark beside a model's name in
running text stays bare.

A slider, a progress bar and a switch run in a groove (`theme::groove`) whose lower lip catches the
light. What fills it is a rounded rod lit from above (`theme::groove_fill`), and what slides along
it is a raised key whose face falls away towards the foot (`theme::knob`).

The primary key, the last red key of a deletion and the lit send key stand slightly raised
(`theme::key_relief`) and sink while pressed (`theme::key_sunk`). Every other button is flat. A
key that is working keeps its width: the spinner takes the place of its words.

Every field is one well (`theme::well_state`), selects included. The one being typed in changes
its ground as well as its ring: white in light, deeper than the rest in dark.

Flow keeps the reading area clear. The two corners use the theme's lights (`theme::flow_light`);
every theme has some, silver in Graphite, because glass needs light to show through it. Their
brightness gently varies on the existing paint clock. With reduced motion, both lights stay at
their resting strength.

Glass is clear in the middle and holds the light in two corners. Its edge is white where the light
falls and fainter where it leaves (`theme::glass_edge`), and dark glass takes the hue of the
theme's night paper (`ColourTheme::glass_dim`). Shadows take the theme's ink. Do not spread a
colour over the whole sheet: it hides the glass and reads as painted card.
Menus and hover cards are one colour, without the two lights. Standalone prompts use the theme's paper so that small dialogs do not
repeat the desktop wallpaper or lights. The avatar picker keeps each preview at the
chosen angle, leaving idle spins to the conversation.

Primary keys use `theme::primary_fill`, a step deeper than the accent in light and lighter in
dark.

Small words (muted, secondary, warning, danger) read at 4.5:1 on every surface, in a well, on a
hovered row and on their own wash. `theme::legible_on_washes` moves them there for each look, so
a view takes the colour from the kit and never dims it. The subtitle of a chosen row takes
`theme::row_caption`. On a mid-tone paper the ink itself cannot reach that.

First-run pages also stay plain. Genmubot UI rules out the generic violet-to-pink wash,
the Inter typeface and slanted interface type. The regression test in `src/scale_tests.rs`
(`the_generic_ai_look_stays_out`) enforces this.

Sizes written into a view come from Genmubot UI's scales, and `src/scale_tests.rs` fails on one
that does not: text is 12, 13, 14, 15, 20 or 32; icons 14, 16, 20 or 24 (13, 15, 16 inside a
key); controls 24, 28, 32 or 36 high. A size off its scale for a reason is a named constant
with the reason beside it (an emoji's glyph, the composer's 34pt keys). The first-run pages set
their own type. A text key is 32 high and a large one 40, an icon key 28, a widget rail row 32.
Edges line up. Replies, the owner's messages, the date and the composer share one column
(`conversation::chat_column`); a scrolling list keeps the same inset on both sides, with the
scrollbar running inside it.
Everything focusable wears `theme::focus_ring`; the same file fails on a function that makes
something focusable without it.

One piece each: tabs are `view/tabs.rs` (24pt capsules in a 28pt sunken track, as wide as their
words, `compact` for a narrow pane), a text link is `link_capsule` in `view.rs`, a pressable
row is `view/list_row.rs`. In a Bot's reply a link to a file, or a named link to an app in
`APP_HOSTS` (`view/markdown.rs`, whole host names only), is a chip with that file's or app's
icon; any other page, an address written out in full and a link in a table stay underlined
words. A Bot colours words by what they mean, `[down 40%](tone:danger)`: `tone_ink` there names
the tones, each a theme ink, and there is no way to ask for a colour of its own. A table is as
wide as the reply's words, keeps short cells on one line and scrolls by itself when it cannot
fit. A formula is a `latex` block with its preview. A dismiss key
(Cancel, Skip, Later) beside a primary or destructive one wears the Ghost look, as
`confirm_dialog` does; `scale_tests::dismiss_buttons_built_by_hand_are_ghost` checks the ones
built by hand.

A page's own tabs (公司's 考勤, 账簿, 客户管理, 团队保险箱 …; 市场's 个人/团队 and 市场/已获取/我的发布)
stand at the right end of its title row; below 500pt they move to a row under the title, at its
right. The page's tools (month picker, search, its one primary button) go in the row under the
title when the page has tabs, in the title row when it has none. The whole layout of these cards
(公司, 市场) is the Workbench spec in the Genmubot UI design system. Each tab strip is `tabs::named`: a glyph for every tab, the chosen one's name written beside its
glyph, the others' names on hover. When the page is narrower than `ICONIC` (520pt,
`view/company.rs`) the chosen one drops its name too, so the row stays one line. Filters of a
list (全部, 密钥, …) are not page tabs: they stay above the list they filter.

In a Bot's reply a card's title is the key that keeps it (`title_chip`, `view/widget/answers.rs`).
Its data stands on cards of its own (`board`, `view/widget/nodes.rs`): a few short figures large
and side by side, or one table with a column for each thing compared. A table of figures has a
rule between its columns that runs unbroken from the names to the last line. Figures that open a
card stand large; further down they are lines of its list. A row's subtitle stands beside its
title, never under it, and a chart carries its own name. A Bot's question gives each answer a
numbered key of its own (`ChoiceGroup::apart`); options in a form share one
track.

Robot path assets are in `assets/art/`; the bundled fonts and their OFL license are in
`assets/fonts/`.

The client builds without `web/`. What it shares with the website lives in `shared/`:
the translations (`shared/locales`), the emoji catalog (`shared/emoji`) and the office
readers (`shared/officeRead.ts`). Its icons are in `assets/`. The npm packages here are
only for the document viewer and its browser test:

```sh
npm --prefix client-rune ci --ignore-scripts
npm --prefix client-rune run build:documents   # assets/documents/viewer.js, pdf.js and pdf.cmaps.json
```
