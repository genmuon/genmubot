# Widgets

Choose **+** next to the bookmarks to add a widget. On desktop, **+** and the account shortcuts stay below the scrolling bookmarks. If the window is too short for both groups, scroll the whole rail. On a phone the button stays on the right as you scroll through bookmarks. Add a mailbox, pick a connected app or open its connection settings. GitHub is available in developer mode. Team widgets use the team's own connections.

Use **+** in the **Bot** list or a writable **Space** folder header to create items directly. On desktop, **Minimize** stays in the widget header, and **More actions** appears when you hover the widget; widgets without secondary actions omit it while docked. Open **More actions** to refresh connector or data-source widgets, choose GitHub repositories, edit a custom widget or access mailbox actions, and switch **Usage** between **Usage** and **Storage** from its top-left tabs. On a computer, click a bookmark to open its widget and, in a wide window, again to put it away; drag it to move it, or right-click it for its menu. An open pane released on the bookmark rail is put away too, and a stack of bookmarks only moves along the rail. On a phone, hold the bookmark and choose **Move earlier** or **Move later** under **More actions**. Removing a widget requires confirmation.

To make a custom widget, choose a template or describe what you need. A Bot writes a JavaScript program using Genmubot's components. The Rune client renders these natively. The website playground runs the same prelude in the browser for demonstration.

## Desktop widgets

Added widgets — such as Mail, GitHub, Calendar, Notion, Linear, pinned reply cards and custom widgets — can detach onto the desktop alongside Desktop Bots, while the built-in Bot list, Collaborations, Space and Usage panes stay in the workbench. Drag an added widget's header or bookmark to the edge of the desktop app. An open pane follows the pointer across the edge, while a bookmark or reply-card pin previews the full window only as the pointer approaches the window boundary. Release outside to detach it, or bring the pointer back before releasing to keep it docked. You can move a detached widget over Genmubot and leave it there. To dock it, choose **Put back in sidebar** under **More actions** or in its bookmark's menu, drag it onto the bookmark rail, or hold Shift before you drag it onto the workbench. Double-click the header to switch in either direction. On Wayland the compositor controls placement. Use the menu or double-click the header to return the widget.

Select **Minimize** in the widget header to leave a round icon on the desktop. Click the icon to restore the full widget, or right-click it to put it back in the sidebar. For a line of status, choose **More actions → Dynamic Island** in Mail, GitHub or Calendar widgets. Mail shows the unread count, GitHub a dot for pull requests that need you, and the calendar the time and title of an event that is about to start or under way. Click the island or the workbench bookmark to restore the full window at its previous size. Hover the island to reveal its dock and minimize buttons. Drag either compact form to move it, or drop it on the bookmark rail (or hold Shift before you drag it onto the workbench) to dock it. Drop a desktop widget at an edge of the screen to park it as an icon that stays in front. Other windows can cover every other form, the island included.

Individual Bots live on the desktop as **Desktop Bots** (enabled by default for your main Bot). Drag any Bot out of the sidebar onto the desktop — or right-click a Bot and choose **Put on desktop** — and drag a Desktop Bot back onto the workbench (or right-click it and choose **Hide**) to put it away. Click a Desktop Bot to open its floating quick chat (or decide a waiting approval directly), drop files, text, mail letters or widget cards onto it without switching the workbench's active conversation, or choose **Select area to ask** to attach a screen region.

All three widget forms use frameless windows and follow the app theme. Open a pull request, compose mail or inspect a file in a separate window, even when the main window is closed. Settings and Market also open independently. Menus stay with their controls. A dialog opens in front of its parent. Dismiss the dialog to continue reading in the same window. Selecting a Bot or conversation brings up the chat. To switch conversations, use the menu under the Bot’s name in the right panel. On narrow screens the right panel button opens the conversation list directly. Background alerts use system notifications.

Closing the main window keeps desktop widgets running. Closing an individual widget window returns it to the workbench. Quit Genmubot to stop all widgets. On Linux, where there is no tray, close the workbench after docking the last widget to quit.

The next launch restores each widget’s last form and placement for the same local profile and workbench. Turn on **Settings → General → Open at login** to restore them when you sign in to your computer. Each widget keeps its existing data, permissions and script instance when it moves.

## Data directory and matching releases

Real data from format 3 onward is upgraded step by step. Earlier formats only ever held test data: at startup a read-only check refuses them, the old files are left as they are, and the program neither clears them nor switches to another data directory.

## What a program looks like

```js
let n = 0;
widget({
  needs: [],                       // optional: "secret:name", "schedule"
  sources: {                       // optional, at most 8
    prs: { connector: "github", get: "/search/issues?q=is:open+review-requested:@me", every: 300 },
  },
  view: ({ data, errors, kept, width }) =>
    card({ source: "GitHub", title: `${data.prs?.items.length ?? 0} PRs waiting for your review` },
      rows(...(data.prs?.items ?? []).map((pr) => row({ title: pr.title, meta: ago(pr.updated_at), open: pr.html_url }))),
      button("Add one", () => { n += 1; keep({ n }); })),
});
```

- The whole program is one script that calls `widget({...})` once to register itself. Module-level variables are runtime state (games, timers) and are gone when the panel closes; use `keep()` for anything that should stay.
- The runtime is QuickJS, with no `fetch`, DOM, `Intl` or `localStorage`. Each call (render, event, timer) gets at most 50ms, memory is 16MB, and code is at most 256KB.
- The shared parts live in `widget/`: `widget/prelude.js` holds the global functions and checks that every host loads first (including the common board primitive `board()`), and `widget/src/lib.rs` is the Rust host (Rune, server). The website playground runs the same `prelude.js` and the example board-game pack `examples/widgets/board-games.js` directly in a Web Worker, without timers, data sources or `keep()`. Rules are written only once, in `prelude.js`; hosts don't repeat them.

## What view gets

In `view(ctx)` and in every event handler:

| Field | Meaning |
|---|---|
| `data[name]` | What the data source returned: the parsed value if it is JSON, otherwise text; `undefined` until it arrives |
| `errors[name]` | One sentence when this data source failed |
| `kept` | The value saved with `keep()`, `null` if nothing was saved |
| `width` | Width of the panel's content area (points) |
| `locale` | The app's language: `zh`, `zh-Hant`, `en`, `ja`, `ko`, `id`, `de`, `es`, `fr`, `it`, `nl`, `pl`, `pt`, `ru` or `tr` |
| `currency` | The app's currency setting: `JPY`, `USD`, `CNY` |
| `island_id`, `bot_id` | The IDs of this widget and of the Bot that made it |
| `dark` | Whether the panel is currently dark. Theme color names follow it on their own; you only need it when writing `#rrggbb` in `draw` |

## Parts

A row of badges uses colored dots and labels. Adjacent buttons in a `columns` or `spread` group share an action bar. An immediately following link can join that bar. Mixed rows with fields or images keep their original layout.

`view` returns one part or an array of parts (wrapped in a `stack`). Give the items of a list that changes a `key`, so each keeps its open or typed state. Strings and numbers are treated as `text`; `null`, `false` and `""` are skipped, so you can write `cond && part`. Parts have no color, font size or spacing parameters.

A node's JSON is `{"t": type, "p": {props}, "c": [children]}`; an event prop is `{"$h": index}` in the JSON and is valid only until the next render.

| Part | Call | Props | What it draws (the old ui-* look it replaces) |
|---|---|---|---|
| card | `card({cover, source, logo, icon, title, hero, press, fold, folded, key}, ...children)` | cover is a cover image URL (flush with the card's top and sides, always cropped to 16:9), source what the card is about, logo a small image next to the source, icon an icon next to the source (names under icon), title a one-sentence conclusion, hero a big number, press makes the whole card clickable, fold: true lets the title fold and unfold the card, folded: true starts it folded | A card: cover image → conclusion → hero → child parts → source line (small text). A card without a title is headed by its source instead. A chart, a table or a group of figures stands a little further from the part of another kind above it. The card and each row inside it can be dragged into the chat |
| text | `text(value, {tone, size, clamp, align})` | tone: muted, strong, or success, warning, danger, iris (colors with a meaning, such as up/down or over budget); size: small, body, stat, hero; clamp number of lines; align: start, center, end | A run of text in four sizes |
| rows | `rows({lined}, ...row)` or `rows(...row)` | lined turns the separators on or off | A list, with separators by default when every child is a `row`. Values, and the text or badge rows end with, line up from row to row (one wider than two fifths of the list keeps to its own row; a row without one keeps its place empty unless that would cut a title); when one row has no space for its meta beside its title, every row puts it under the title |
| row | `row({title, meta, tag, tone, notes, value, image, round, logo, icon, press, open, key}, ...trailing)` | meta secondary info, tag a small pill before meta (such as a PR's state), tone its color (success, warning, danger, iris), notes up to eight short remarks under the row, each text or `{text, tone}`, value a number on the right, image the URL of a 40pt thumbnail at the start of the row (cropped square, or round if round is true, for avatars), logo a 20pt small image at the start, icon an icon at the start, open a URL opened on click; trailing: at most two text, badge, icon, button, toggle or check, placed after value | One list row. A trailing toggle or check draws only the switch or checkmark; title names it |
| pairs | `pairs([[name, value], ...])` or `pairs([[name, value, color], ...])` | color: accent, success, warning, danger; draws a dot before the name, for use as a chart legend | Two columns of names and values (formerly dl); when a row doesn't fit, the value wraps below the name, right-aligned. In a reply the list is a table: `heads` (`["Item", "Cost", "Notes"]`) names its columns, and every cell starts at the left |
| steps | `steps([names...], current index)` | | Step progress: a row of dots joined by a line, finished ones checked, names under the dots |
| badge | `badge(text, tone)` | tone: success, warning, danger, iris | Status text |
| icon | `icon(name, {tone, size})` | tone: muted, or success, warning, danger, info, iris; size: small, large, body size if omitted. The name must be one of: search, plus, check, x, sparkles, star, smile, thumbs-up, thumbs-down, gift, trophy, zap, snowflake, paw, user, bot, calendar, calendar-clock, chart, trending-up, dashboard, grid, list-checks, sliders, mail, inbox, send, reply, archive, trash, file, file-text, folder, paperclip, copy, pencil, newspaper, download, upload, refresh, repeat, store, credit-card, boxes, palette, shield-check, globe, terminal, alert, alert-circle, arrow-left, arrow-up, chevron-left, chevron-right, chevron-down, clock, play, pause, bell, flame, heart, sun, moon, bookmark, filter, link, volume | A line icon bundled with the client (mostly the Solar icon set, attribution in `client-rune/credits.json`), no network. Draw any other shape with `draw` |
| stat | `stat({label, value, press, selected})` | | A label over a large figure (formerly ui-stat). In a card, figures stand on the card itself; with `press` or `selected`, each is a key of its own |
| stack | `stack(...children)` | | Vertical stack |
| columns | `columns(...children)` | | Horizontal row: buttons and fixed-width images (size logo, small, medium) keep their own width, the other parts split the rest evenly; draw and full-width images keep their aspect ratio. Image on the left, text on the right is `columns(image(url, {size: "medium"}), stack(...))` |
| spread | `spread(...children)` | | Horizontal row, justified to both ends; parts that do not fit wrap onto the next line |
| grid | `grid({min}, ...children)` | min minimum width of a cell | Responsive grid: equal-width cells, as many columns as fit; cells in an incomplete last row don't stretch and stay aligned with the rows above. A grid, columns or spread of stats alone sets its own columns from the width of its figures: as few lines as they fit on, as even as they go |
| spacer | `spacer()` | | Fills the remaining space |
| button | `button(text, handler, {variant, tone, icon, disabled, key})` | variant: primary, secondary; tone: danger; icon a name under icon; disabled: true greys it out | A button, secondary and small by default |
| input | `input({value, placeholder, kind, change, submit, key})` | kind: text, number, password, date, time, multiline | A text box; change fires on every keystroke, submit on Return. multiline is several lines: three at first, growing to eight as you write; Return inserts a newline and Cmd/Ctrl+Return submits |
| select | `select({value, options, change, key})` | options: `["a"]` or `[{value, label}]` | Dropdown |
| toggle | `toggle({label, value, change, key})` | | Switch |
| check | `check({label, value, change, key})` | | Checklist row: a checkmark and text; checked items fade and are struck through |
| slider | `slider({label, value, min, max, step, change, key})` | label is shown above it, with the value at the right end | Slider |
| tabs | `tabs({value, options, change, key})` | options as in select | A row of segmented tabs, the selected one darker; change receives the selected value |
| bars | `bars([numbers...], [labels...], {label, unit, height})` | label a title above the chart, unit follows the figures shown on hover, height in points, from 48 to 220. With as many labels as numbers, each label sits under its bar; otherwise they are spread evenly from left to right | Bar chart with rounded bars, starting at 0 (negative values go down), the last bar darker |
| line | `line([numbers...], [labels...], {label, unit, height})` or `line([[numbers...], [numbers...]], [labels...], {label, unit, height})` | label and unit as in bars, height in points, from 48 to 220. Labels are spread evenly from left to right; at most four lines, a shorter one ending at its last number | Line chart, vertical range from the minimum to the maximum. A single line has a light fill below it; several lines share one vertical range and use accent, success, warning and danger in turn; write the legend with colored pairs |
| ring | `ring({value, max, label, tone, center, size})` | tone as in badge, the accent color if omitted; center the text in the middle, the percentage if omitted; size in points, from 44 to 128 | Circular progress |
| progress | `progress({value, max, label, tone})` | as in ring | Horizontal progress bar, label above, percentage on the right |
| draw | `draw({width, height, shapes, press, move, key})` | The coordinate system is width × height and stretches with the panel; press receives `{x, y}` on a tap; move receives `{x, y, phase}` on press, drag and release (phase: down, move, up) and can't be used together with press (to tell a tap apart, check whether a move came before up); key receives `{key}` for key presses after the canvas is clicked (left, right, up, down, enter, space or a single lowercase character) | A free canvas, see below |
| image | `image(url, {alt, size, ratio, round, caption, dark})` | size: logo (20pt small image next to a name, white background, not cropped), small (48pt wide), medium (96pt wide), full (fills the width, the default); ratio: square, wide (16:9), tall (3:4), cropped to that ratio; if omitted, full-width images keep their own ratio and fixed-width images are square; round crops to a circle; caption a line of small text below the image; dark puts a light image on a dark background | An image. When putting several images in a grid, give them the same ratio so they line up |
| link | `link(text, url)` | | A link |
| empty | `empty(sentence)` | | The one sentence shown when there is no data |

Only card, rows, row, stack, columns, spread and grid can hold child parts. One render has at most 4000 parts and 24 levels of nesting.

Pass a boolean as `value` for `toggle` and `check`, and a finite number for `ring`, `progress` and `slider`. The host keeps these types and rejects strings in their place.

For `ring` and `progress`, omit `max` for a percentage or supply a positive number. A missing value or an invalid explicit maximum leaves the result unknown. When copying a chart, the unit appears once with its heading. A missing point or a number outside the plot's range keeps its place as a dash.

Each item of `draw.shapes` is one of the following, and may carry `fill`, `stroke`, `width` (line width), `radius` (rect corner radius), `size` (label font size) and `opacity` (0–1, multiplied into the color, so a faded theme color still follows light and dark mode):

- `{rect: [x, y, w, h]}`, `{circle: [cx, cy, r]}`
- `{arc: [cx, cy, r, start, end]}`: angles in degrees, 0 at 12 o'clock, clockwise. With `stroke` it is an arc (gauges, ring charts); with `fill` it is a wedge (pie charts); at most one full circle
- `{line: [[x, y], ...]}`, `{polygon: [[x, y], ...]}`
- `{label: [x, y, text]}`

Colors are theme color names (`text`, `muted`, `accent`, `surface`, `success`, `warning`, `danger`, `iris`) or `#rrggbb[aa]`. At most 2000 shapes. Stroking arcs and polylines with a translucent color darkens every joint where segments overlap, so stroke with opaque colors.

## Cards in replies

Use plain text for a short answer. When a person can learn more by comparing, adjusting or inspecting something, put a short conclusion above a `genmubot-card` fence. Write one JSON part or a list of parts (a `stack`). Each part uses `t` for its type, `p` for its properties and `c` for its children. A string or number in the list becomes text. Write properties before children so a reader can use the first complete child while the rest arrives. Include a source for measured data. A top-level `fallback` string can summarize a part that older readers cannot draw.

For example, a daily increase of $5 for 30 days adds $150. The reader can change either value without calling the Bot.

```genmubot-card
{"t":"card","p":{"title":"Extra spend in USD"},"c":[
  {"t":"slider","p":{"key":"daily","label":"Per day","min":0,"max":50,"step":1,"value":5}},
  {"t":"input","p":{"key":"days","kind":"number","label":"Days","value":"30"}},
  {"t":"stat","p":{"label":"Extra spend","value":{"field":"daily","mul":"days","suffix":" USD"}}},
  {"t":"button","p":{"action":"reset"}}
]}
```

The same native renderer draws cards, rows, text, badges, icons, pairs, steps, statistics, progress, rings, charts and layouts. The following data bindings are specific to replies.

- Give each control a unique `key` of up to 64 bytes using letters, digits, hyphens or underscores. Use `toggle` (a switch), `check` (a checklist item) or `details` with a label and a boolean value. Open details show their children, and a `details` without a key is named by its place in the card. Use `input` with kind `text`, `number` or `multiline` (its label remains visible beside the field, or above it on narrow screens), a `slider` with a positive step, or a `filter` with up to 12 string items. Set a part's `p.when` to `{"field":"range","eq":"Week"}` to show it only for that choice. Without `eq` the part shows while a switch is on. `"7"` and `7` are the same choice. A part whose control is missing from a complete card is shown. A `check` that shows another part is an option: ticked, it is not struck out.
- A number in a stat, text, badge, row, ring, progress, line or bar value or a drawing coordinate may use the small expression above. `mul` and `add` accept a number or another numeric field name. A number input reads `1,000` and full-width digits. If a term is unreadable or a result exceeds a trillion in magnitude, text and copies show a dash. A ring or progress meter says the value is unknown. A chart leaves a gap at that position. A drawing omits only the shape with the missing coordinate. A measured zero keeps its value. A computed value is grouped by thousands and shows at most two decimals, so a year or an ID is written as text, not computed. `digits` (0–6) fixes the number of decimals, and `suffix` adds a unit. A `draw` needs a descriptive label and theme colors. A `diff` takes a unified diff in `p.patch` (up to 32 KiB and 400 lines).
- A `button` names an `action`. The app provides its label. `copy` takes the current visible values. `reset` restores initial values. A complete card with a slider, input, check, toggle or filter gets a reset button from the app when the Bot wrote none. The message's own copy, quote, search and export, the sidebar and notification previews, and connected channels such as Telegram use readable text with original values, including hidden branches, each under a line naming its choice such as `[Week]` or `[tax ✓]`. They never incorporate the reader's local edits.
- `github` takes `repo` (owner/name) and a numeric PR `number`. It opens the existing PR view, including the checks and preview links available for that repository. For `mail` and `reply`, use the same entry from `GET /accounts` for `mailbox` (the widget ID) and `address` (the signed-in address). Include the message's `folder` and `id`. A button without an address is not drawn. If the account changes, the card cannot open the message or start a draft. Use a filter for the original and translation. A `reply` button may copy a visible input's `field` into a new draft. The actual letter supplies the recipient and thread. Existing drafts are preserved. Only the mail composer can send it. A `github` button is drawn only where a pull request can open: in developer mode, or with a team's shared read-only feed. A button that cannot open says why: the Bot has no access, the mailbox needs a new sign-in or changed account, or the mailbox is still connecting. In a pinned pane the reason is shown under the card.
- A completed card can be pinned or dragged out by its pin handle. By default the pin is a local snapshot. For a live dashboard put the ID of an existing widget owned by this Bot in `p.live`. Its handle opens or moves that widget with its existing data, timers, sandbox and approval rules. To keep a snapshot and provide a separate route to live data, use `{"t":"button","p":{"action":"widget","widget":"existing-id"}}`. Never invent IDs. The chat always retains the original snapshot. A pinned card scrolls in its pane, is named by its title or its first words, and is removed with Unpin.

The card parser in `widget/src/reply.rs` accepts up to 256 KiB, 400 parts, 12 nested levels, 64 keys and two buttons. Drawings permit 128 shapes and 512 line or polygon points. It never runs scripts, opens arbitrary links, loads images or dispatches widget handlers. An incomplete object cannot trigger an action. A reply that was stopped or cut mid-card, or a card that ends in a stray comma, keeps its complete parts above a note that it is incomplete. So does a card followed by more parts outside its brackets; a surplus bracket or comma after it is ignored. Other malformed input falls back to a summary or a notice, with source available in developer mode. For live data or more complex interactions, build a normal widget as described below.

Chat cards use the width available in the bubble, up to 520 points. The title wraps at the top and the source follows the content. In a pinned pane the title stays in the header if it fits. Renaming the pane keeps the original title above the content.

- Use the same form layout for inputs, totals, lists, charts, progress and steps. Adjacent fields share a divided settings list. The app lines up amounts and stacks long values or options when space runs out.
- To compare things, give each its own `pairs` with a `p.title` (its name) and the same labels, side by side in `columns`. They are drawn as one table: a column for each name and a line for each label. On a narrow screen each label stands over its line of figures. Without room for that, or when fewer than half the labels are shared, each name heads its own list.
- Two to four short figures in a `pairs` of their own stand large, side by side: use them for the totals above a table. Dates, times and words, or figures too long for their share, are drawn as a list.
- Write a figure first and its conversion or remark in brackets after it, as in `$156.69 (about ¥25,305)`. The card sets the bracketed words smaller, under the figure.
- For a line chart supply up to four series, indexed from the first tick. A shorter series ends at its last observation. Copies and hints keep its place beside longer series. A single tick can show its value directly. With several ticks, an isolated point keeps its position on the axis. Dense axes keep their endpoints. Hover over a bar or a point to read its value.
- The first available destination is the primary action. Copy and reset are secondary. On titled forms the automatic reset sits next to the pin. Untitled forms and pinned snapshots keep it in the action row.

Local controls use the device's existing workbench preferences, independently for each conversation, message and card. A card is counted among the cards of its message, so narration that is not loaded does not move its values. The most recent 128 edited cards share a 128 KiB save budget. A single text field holds up to 4096 bytes. Up to 64 snapshots can share 384 KiB. Removing a pin leaves the answer in chat.

## What a program can do

| Function | Purpose |
|---|---|
| `keep(value)` | Saves user state, at most 256KB, replacing the whole value |
| `request({connector, method, path, query, body, done})` | A connector write. The host asks for confirmation first and sends only after the owner clicks; `done(reply, error)` receives the result. The connector `genmubot` changes Genmubot itself, see "Changing things in Genmubot" |
| `open(url)` | Opens a link |
| `refresh(name?)` | Refetches one data source, or all of them, right away |
| `every(ms, fn)` / `stop(id)` | Timers, 16ms at the fastest; the host pauses them while the panel isn't shown |
| `notify(title, body)` | Only usable in `schedule.run`. While the desktop client is open it shows as a system notification: the title is the Bot's name, the content is the title and body given here, and clicking it opens this Bot; it is shown even when Genmubot is in front. It follows the "Notify when a reply finishes or needs you" switch in Settings; with "Show message previews in notifications" off, only the Bot's name is shown. At most 3 per run; the server keeps them for only 60 seconds and drops them if no desktop client is online in that time. Phones have no push and don't receive them |
| `ago`, `date(value, "date"/"time"/"full")`, `duration(seconds)`, `number(n, digits)`, `money(amount, currency?)` | Formatting |

## Board primitive and board-game examples

`widget/prelude.js` has a built-in common board drawing primitive, `board()`. Complete rules for nine board games, with win detection and computer opponents, are an open-source example in `examples/widgets/board-games.js` (the core engine no longer bundles the whole board-game rules pack; the website playground and community widgets can pull it in as needed):

| Game | Sides | Rules |
|---|---|---|
| `chess()` | w, b | Castling, en passant, promotion, checkmate, stalemate, the fifty-move rule and insufficient material; threefold repetition not implemented |
| `xiangqi()` | r, b | Hobbled horse, blocked elephant eye, cannon screens, pawns crossing the river, generals may not face each other; having no legal move loses |
| `shogi()` | s (moves first, at the bottom), g | Drops from hand, promotion (when optional, both faces pop up on the board to choose from), nifu, no drops onto squares a piece can never leave, no checkmate by pawn drop; sennichite and entering king not implemented |
| `go(size = 9)` | b, w | Captures, no suicide, simple ko; two passes in a row end the game, area scoring, 7.5 komi, dead stones are not removed automatically (capture them, then pass); `view` has a Pass button underneath |
| `gomoku(size = 15)` | b, w | Five or more in a row wins, no forbidden moves |
| `reversi()` | b, w | A side with no legal move passes automatically; when neither side can move, discs are counted |
| `checkers()` | b (at the bottom, moves first), w | English draughts: capturing is mandatory, multi-jumps go to the end, a man reaching the far row is crowned and stops; forty moves with no capture and no man moved is a draw |
| `connect4()` | r, y | Click a column and the piece drops to the bottom; four in a row wins |
| `tictactoe()` | x, o | The computer never loses |

| Member | Meaning |
|---|---|
| `view({you, move, flip, promo})` | The drawn board (`draw`; for go, the board plus a button), handling piece selection, move hints and moves itself; `you` limits which side the player plays, `move(m)` is called after the player moves |
| `status()` | `{over, winner, reason, check, text}`, with `text` already written in the `locale`; go and reversi also have `score` |
| `turn`, `board`, `last`, `history` | Read-only copies; shogi also has `hands` |
| `moves(square?)`, `play(from, to, promotion?)` or `play(move)`, `undo(steps)` | Only legal moves are accepted; a drop is `{drop, to}`, a pass is `{pass: true}` |
| `ai(ms = 30)` | Time-limited search, at most 40ms, leaving room for the rest of the code in the same call |
| `save()`, `chess(save)` | A save is the list of moves, handed to `keep()`; restoring doesn't recheck each move's legality, so it doesn't run past the time limit of one call |

### Common look

Every board is drawn through `board()` and looks like Genmubot: the board background, grid lines and dark squares are faded theme colors (`muted`, `accent` with `opacity`) that switch with light and dark mode, and the canvas itself has rounded corners. Pieces are round with a light shadow (pentagons for shogi), in a fixed set of colors: `light` ivory white, `dark` ink, `ivory` the wood color of xiangqi and shogi, `red`, `yellow`. The selected square, last move, legal moves and check all use the same markers (selected is an accent background; the last move is an accent outline on square boards, and an accent halo or a small dot on the piece on point boards; an empty legal point is a small dot, a capturable piece gets a ring around it; check is a danger background).

The Bot writes the game rules directly in the widget script (see `examples/widgets/board-games.js` for reference) and draws the board with the built-in `board()` primitive instead of drawing from scratch with `draw`:

| Parameter | Meaning |
|---|---|
| `rows`, `cols`, `cell = 40` | Number of rows and columns (1–25) and the size of each cell; all coordinates use this scale |
| `grid` | `squares` plain squares, `checker` alternating dark and light squares, `points` play on intersections, `holes` holes dropped into from above, `lines` inner lines only (tic-tac-toe), `none` draw your own lines in `under` |
| `pieces` | Each item is `{at: [row, col], tone, label, ink, ring, shape, down, scale, font}`; `shape` is `disc` (default), `pentagon` (`down` points it downward), `x`, `o`; `ring` is the color of a thin circle inside the piece |
| `pick`, `last`, `hints`, `alert`, `stars` | The selected square, the squares of the last move, legal squares, the square in check, star points |
| `flip` | View upside down; the squares `press` receives are still the board's own rows and columns |
| `top`, `bottom` | Height reserved above and below the board (shogi pieces in hand); `press` receives `null` and the raw point there |
| `under`, `over` | Extra shapes, drawn below the pieces and on top of everything, respectively |
| `press(square, point)` | Which square was clicked |

## Trial run before saving

`island_save` runs the widget on the server before saving: once with data sources not yet back (`data` empty), once with every data source failing, and once with the data fetched. Then `Widget::exercise()` runs the timers registered at start once, presses every button, input, select, tab, toggle and slider, taps `draw` 24 times at random (also trying drags and key presses where there is move or key), and redraws after each. If any step throws or times out, nothing is saved, and the error says which step. All effects are discarded: nothing is saved, sent or opened.

## Data sources

| Form | Who fetches |
|---|---|
| `{connector: "github", get: "/path", every}` | The server does a read-only GET with the owner's connector token |
| `{connector: "genmubot", get: "/computers", every}` | The server reads Genmubot's own data, see "Genmubot's own data" below |
| `{get: "https://..."}`, `{post: "https://...", body}` | The server fetches a public address |
| `headers: {token: "{secret:sample}"}` | The server substitutes the secret the owner entered; secrets can only go in headers and the program can't read them |

`every` is in seconds; 0 (the default) means fetch once when opened, otherwise at least 60.

### Genmubot's own data

A widget can draw data from inside Genmubot: the computer list, usage, Bots, chat history, memory, routines, settings and so on. Write a data source whose connector name is always `genmubot`; `get` is the path of the app's own API without `/api`, and may carry query parameters (`/usage?days=7`). `data[name]` is that endpoint's reply.

- The server calls the same API handler in-process, without going over the network and without a token.
- **Only what is on the list can be read.** The list is `READS` in `server/src/islands/own.rs`; each entry has the path (`*` is one segment), the kind of data the owner is asked to approve, and a fixed description of the public fields. Anything off the list is refused at save time. To add a readable endpoint: add an entry to `READS` with a field description that doesn't depend on actual content; if the kind is new, add the Japanese and English translations of the `读取 Genmubot 的…` key ("Read your … in Genmubot") to `server` in `shared/locales`. Both the Bot's instructions and the approval prompt are generated from this table.
- **Deliberately not on the list**: `/state` (it carries a request token), sign-in and payments, mailboxes and other connected accounts, file contents, Telegram pairing, another computer's screen and takeover, and any endpoint that changes something when read.
- **The owner clicks Allow once, and again when the Bot changes `needs`, `sources` or `schedule`.** The approval card has one sentence per kind of data ("Read your chat history in Genmubot"). The kind's name must cover everything the reply actually carries: the Bot list reply includes the start of each Bot's latest message (`last_preview`) and what it is doing (`doing`), so this kind is called "Read your Bots in Genmubot and their latest messages". The Bot's connector list is not consulted here: the gate is the owner's approval of this widget.
- **The Bot sees no content before the owner allows it.** The trial run before saving doesn't call these data sources' endpoints; it only adds `data_shape` to the result, taking the fixed public fields and types from the list, `/search` included. The description doesn't change with the actual data, query parameters or whether an ID exists, and contains no keys from private configuration. An array item describes the element type, `string|null` and the like mark nullable fields, and `any` or an empty object marks content that isn't expanded; only common fields are listed, and the Bot writes `view` from them. Once the owner allows it, the widget can store the data it gets with `keep()`, and the Bot that wrote the widget can read stored values, so the lines on the approval card are exactly what the owner agrees to let this Bot see.

### Changing things in Genmubot

`request({ connector: "genmubot", method, path, body })` changes Genmubot itself. `path` is again the app's API path without `/api`, and `done` receives that endpoint's reply.

- **Only what is on the list can be changed.** The list is `CHANGES` in `widget/src/lib.rs` (shared by server and client); each line is a method, a path (`*` is one segment) and the name of the operation: appearance, settings (prevent sleep, avatar, currency), messaging a Bot, stopping a task, running and turning routines on or off, stopping a background process. To make an endpoint changeable, add a line; if the name is new, add its Japanese and English translations to `ui` in `shared/locales`. Both the Bot's instructions and the sentence on the confirmation card come from this table. Method and path must both match; anything off the list returns 400.
- **Turning a routine on or off only accepts an `enabled` boolean**, not notifications or other settings; a request with any other field is refused as a whole.
- **Deliberately not on the list**: approving pending items (widgets can read what is waiting for approval, and being able to write would mean approving on the owner's behalf), sign-in and payments, connected accounts, other computers, Bot permissions and personas, and every kind of deletion.
- **Review each request in the widget.** The card shows the service, operation, target and request details. Check the Bot name before choosing an action such as **Message a Bot**. Other requests may show **Approve**. **Cancel** declines just this request. Direct appearance changes have the exception below.
- **Appearance needs no confirmation when changed directly**: only a `PATCH /desktop/preferences` sent synchronously from the owner's direct interaction in the current widget (a click, typing and so on) takes effect immediately, just as it would in Settings. Appearance requests from initialization, timers or asynchronous reply callbacks still need confirmation each time. Only `themeMode`, `colourTheme`, `glassMode`, `glassTint`, `fontSize` and `uiSize` are accepted. `colourTheme` takes one of the ten free themes (`teal`, `ocean`, `indigo`, `mulberry`, `sakura`, `coral`, `amber`, `olive`, `pine`, `graphite`); a theme from a redeem code (`wisteria`) and a color of the owner's own are not accepted, because the picker in Settings decides those per account. A request with any other field is refused as a whole. After sending, the host switches to the new appearance at once; other devices follow through the existing preference sync.
- **It goes through the app's own handlers**, so all existing checks apply: field validation, and in teams the rule that only the person who started a turn and the lead can stop someone else's turn (the caller's `x-genmubot-team-*` headers are passed through unchanged). The two checks the team workspace applies to outside requests (`team::authorized`: in a team Bot's workspace only admins can change things and members can only chat, and each person sees only their own private conversations) are applied to this internal call too, so a widget can't do anything a direct request couldn't. With a read-only permission ceiling, everything except appearance is refused.
- The host skips `request()` during a background `schedule` because the owner cannot review the request there.

For connector and public sources alike, `data[name]` is the response body itself, parsed if it is JSON and text otherwise, without the connector's `{status, data, truncated}` wrapper. A non-2xx status or a truncated response is reported as a source error (connectors use their own response size limit), and incomplete data is never handed to the program. In the foreground, the source endpoint's `{error}` fills `errors[name]`; the trial run returns `source_errors`; a background schedule also fills `errors[name]`. Replies to connector writes through `request` keep the original connector contract.

Connector sources and `request()` are both checked against the current connector permissions of the Bot that made the widget, and mailboxes additionally against mailbox authorization, on every fetch, every background schedule and every write. Without authorization they return 403: a source's error goes to `errors[name]`, and a `request` error goes to `done`'s `error`. A mailbox's `/accounts` returns only the mailboxes this Bot may use.

## Preventing data leaks

- The program itself can't send requests; all addresses are fixed in `sources`.
- Requests with a `{secret:name}` header follow no redirects, and a 3xx is a source error. This applies to any custom header name, so a secret is never sent along a cross-origin redirect or one that downgrades to HTTP. Public requests without secrets still follow up to three redirects.
- For widgets that read private data (connectors or secrets), the URLs in `image`, `logo`, `cover`, `open` and `link` (including a row's image) must appear verbatim in the code or in the fetched data; they can't be assembled. `data:image/...;base64,` is always allowed.
- Before actually drawing or opening a URL, the Web and Rune hosts check it again against the source declarations saved by the backend, the original code and what the host actually fetched; `private`, `seen` or rewritten data reported by the VM can't widen what is allowed. Valid URLs returned verbatim by a source can still be used.
- The following need the owner's approval once. A new version keeps the approval unless the Bot changed `needs`, `sources` or `schedule`:
  - anything in `needs`;
  - reading Genmubot's own data;
  - reading private data and a public address together.

## Host protocol

The host runs `prelude.js` first, then runs the widget code under the file name `widget.js`, and after that only calls `__host(op, json)`, which returns `{"ok": value}` or `{"error": "widget.js:LINE message"}`:

| op | Input | Output |
|---|---|---|
| `load` | `{source}` | The manifest `{needs, sources, schedule, private, initial}`; `initial` is the initialization effect |
| `set` | Fields to merge into ctx | null |
| `render` | null | Part tree |
| `event` | `{handler, value}` | Effect |
| `tick` | `{timer}` | Effect |
| `done` | `{id, reply, error}` | Effect |
| `schedule` | null | Effect (called only by the server) |

An effect is `{keep?, requests: [...], open: [...], refresh: [...], timers?: [[id, ms]...], notify: [...]}`. The host renders once more after handling an effect. In later effects, `timers` appears only when it changed, and is then the complete list.

`load.initial` always includes the complete `timers` (`[]` if none), including timers registered by `every()` at the script's top level and not yet stopped; once delivered, the initialization effect is not replayed on the next event/tick/done. Rune takes `Widget::initial_effects()` and must handle it once before the first render. Rust `manifest()` still returns only the declared manifest, without runtime effects.

While the panel is hidden the host stops sending ticks and doesn't make up the missed ones; when shown again, the same runtime resumes its list. Closing destroys the runtime; reopening runs the code again, handles the new initial, and only then starts the timers. The example `let n=0; every(1000, () => n++); widget({view: () => text(n)})` counts as soon as it opens, without a click first.

## Server API

| Endpoint | Purpose |
|---|---|
| `GET /api/islands` | List. Each item additionally has `manifest`, `approval: {needed, granted, asks: [sentences...]}`, `secrets: {name: filled}` |
| `GET /api/islands/{id}/code` | `{code, version, kept}` |
| `POST /api/islands/{id}/data` | Saves the `keep()` value (unchanged) |
| `POST /api/islands/{id}/sources/{name}` | Requires `{version}`, the version from this runtime's `/code` reply, and returns `{data}`. A missing version is refused; the old empty request is not supported. If it doesn't match the server's current version, 409 is returned before fetching. Approval needed but not given is 403 `needs_approval`; a missing secret is 403 `needs_secret:name`; 403 when the owning Bot lacks authorization for that connector or mailbox |
| `POST /api/islands/{id}/image` | `{url, version}`; the version must match the current code. Reads an HTTPS image according to the Bot's current network setting and returns the image bytes, at most 4 MB, as base64. Hosts never request remote image addresses directly |
| `POST /api/islands/{id}/approve` | `{version}`, approves the capabilities this version needs |
| `PUT /api/islands/{id}/secrets/{name}` | `{value}`, sets a secret; `DELETE` clears it. The value is never returned again |
| `POST /api/islands/{id}/request` | `{connector, method, path, query, body}`, called only after the owner confirms in the host; returns `{reply}`; 403 when the owning Bot lacks authorization for that connector or mailbox |

Source version rules: a list version that may be stale must not stand in for the version of the loaded code, and a missing version must not be filled in from the latest list. A 409 goes only to that runtime's error channel; data from another version must never be put into `data`. Sources are fetched with the new version only after the new code is loaded. Hosts must still keep requests tied to the runtime that made them and reject late replies from before a close, reopen or update.

The old `/api/islands/{id}/page` route and `server/src/island.js` have both been removed. Mail widgets (`kind = "mail"`) are still native panels; old data is not migrated automatically.

## What the host UI must do

- In the panel, in order: if approval is needed, show the approval card (listing `asks`, with one Allow button); if a secret is missing, show a password box and Save; if loading, rendering or handling fails, show that one error sentence, Retry and Ask AI to fix. Retry is the same as closing and reopening: it reloads this version of the code and refetches the data. Ask AI to fix sends the error to the Bot that made the widget, the same way Ask Bot to edit does.
- For widgets with data sources, **More actions** has Refresh before Ask Bot to edit, as connector widgets do; pressing it equals `refresh()`. It is hidden while approval is needed or a secret is missing, and disabled while fetching.
- When the Bot in the open chat saves a single widget at a time (new, or with changed code), a wide window on a computer opens it right next to the chat. Another Bot, hidden widgets, a narrow window, a phone, the owner dragging something or having a dialog open, or several widgets arriving at once only mark the bookmark as new, until the widget is opened or the client restarts. The first list after connecting doesn't count.
- `request()` shows the service, action, target and details for review. The host calls the endpoint only when the owner approves that request. The exception is a synchronous `PATCH /desktop/preferences` triggered by direct interaction in the current widget. The host applies the new appearance when the request succeeds. A request to turn a routine on or off only accepts an `enabled` boolean in its body and can't be used to change notifications or other settings.
- Dragging a card into the chat: the card is turned into Markdown (the text of the source line, conclusion, hero and child parts), keeping URLs. Dragging from one row inside the card (a PR, page, event and so on) or from a clickable number tile takes only that item, with the source line set to the conclusion of its card (such as the repo name); a click still does that item's own action. While dragging, a small preview follows the pointer (one line each for the source line, the conclusion or that row's title, and the hero; the widget's name if none are set), and the chat area shows "Drop to add to the conversation"; dropping anywhere in the chat area counts. Mail rows in mail widgets can likewise be dropped anywhere in the chat area.
- Notion widgets: clicking a row opens that page in a Genmubot card instead of jumping to Notion. The card's title bar has Edit (edits block by block and looks the same as when reading, without showing symbols like `##`, `- ` or `<br />`; in a list, Return adds an item and Backspace in an empty item removes it; code blocks, tables and Notion-specific blocks are only displayed and written back unchanged, as are blocks that weren't edited; changes Notion rejects are shown as is, and child pages or databases are never force-deleted), Delete (after confirmation, moves the page to the Notion trash, where it can be restored in Notion) and Open in Notion. The plus next to the search box creates a new page under your own private pages. Databases and pages that can't be read in full can't be edited.
- Timers run only while the panel is shown; data sources are fetched on their `every` schedule, and not while the panel isn't shown.
