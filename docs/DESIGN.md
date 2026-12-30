# Design rules

How Genmubot's screens look and behave, and the one written source for it. What the product is
for is in [PRODUCT.md](PRODUCT.md), what things are called in [product terms](product-terms.md),
how things move in [motion](motion.md). Paths like `view.rs` are under `client-rune/src/`.

When the rules leave a choice open, take the plainer screen. Remove duplicate entries and
decoration. Keep the information needed to make a decision. To check a change, follow the
[verify steps](verification.md).

## Review a screen

Use the shared component first. Keep feature-specific rules with the feature. A label that
only fits in one language, a hidden action or lost input takes priority over visual symmetry.

| Check | Pass condition |
| --- | --- |
| Size | Check the actual pane at 1180 × 800 and 480 × 800 windows, plus the smallest supported phone layout for shared screens. At a breakpoint check both sides. Only the intended scroll area moves. |
| Content | Try empty, loaded, long translated text, busy and failed states. No second error for one failure. Retry keeps the draft. |
| Interaction | Reach the action by pointer and keyboard. Focus stays visible inside clips. Hover and focus leave neighbours in place. The selected state survives pointer exit. A disabled control cannot run. |
| Task | Walk from the entry point through the decision to the result. Before sending, check the account, recipient and content together. With two pending requests, identify which one the focused key will decide. |
| Continuity | Switch between sibling pages at the same pane width. Compare the title, first column, Back, Close and action positions. Keep shared controls anchored as content changes. Different tasks can use different widths. |
| Appearance | Check Flow, Solid and Clay in light and dark, including the open menu. Check reduced motion during a change of page. |

Capture and read native scenes. Check the relevant languages in the serial localization tests
and record which screens and states were exercised. A scene covers its fixtures only. Add a
regression test for the failing case and a passing control in [properties](properties.md).

## Writing and layout

- Cut repeated explanations. Keep the target, permission scope and duration, cost and currency,
  irreversible effects and conditions for enabling an action visible with the decision, including
  on touch screens. Reserve tooltips (`.help(..)`) for optional help.
- Use the terms in [product terms](product-terms.md), one per thing, and no code names.
  A button names its action (Create Bot), never Submit, OK or Confirm.
- Keep an approval's target and key figures beside its decision. Use the operation the preview
  can verify, such as Mark as read or Send email. Include the target or count in the accessible
  name when known. Keep an explicit permission duration. Use a neutral approval label when the
  operation is unknown. A request's own words never choose the button's action.
- Give separate pieces of metadata their own layout instead of joining them with `·`, `|` or
  `/`. Set them at the two ends of a row, or 8pt apart with the lesser one muted. Screen-reader
  text uses a comma. Preserve punctuation in content, filenames, paths, dates and ratios.
- A title and its subtitle share one line, the subtitle against the far end (`titled` in
  `view.rs`). A long subtitle is cut before the title is. The Bot list keeps
  two lines, as do a mail row, whose sender and subject are both read, and the paragraph on a
  template card. A subtitle that has to be read whole (a time, a path, a reason) goes under the title
  where the line has no room for both (`titled_or_under`).
- No cell carries a second line in small type, in a table, a form, a list, an approval or any other
  interactive card. What a value adds (a conversion, a kind, a reason) has a column of its own;
  without room for one, the table splits or the row does; and only then does it follow the value on
  the value's own line, in the same size. The name above a large figure is not such a line.
- Every language fits a phone. A form row can stack. Keep a set of actions together and move
  it below its label when needed. A segmented control stays on one line. Use the compact
  variant or a select when space runs out. Never shrink type to fit. `phone_language_tests.rs`
  checks the scenes it lists in every supported language.
- No label above a title, no zero-padded numbering, no all caps.
- An input has one label. The line under it is for an error only.
- Put each group of related fields on one card. A heading belongs in its first row. Separate
  adjacent rows with one hairline, without an extra rule at either edge. Use
  `view::field::field` for a label on the left and a control filling the rest, including in
  Bot replies. The label moves above when there is no room for both. In a multi-column record
  collapse pairs to a single column before squeezing the controls.
- The new-bot dialog has no names beside its fields: the face leads it at 112, name and purpose
  say what they are in their own hints, and a select shows its icon and value, with its name in
  the tooltip and for screen readers. The team Bot's is the same, and its two switches keep only
  their names, what they do being in the tooltip. A form of other people's facts (host, port, key) keeps its
  labels, because a filled field no longer shows its hint.
- A file's name is cut in the middle (`truncate_middle`), so its kind still shows; other names
  are cut at the end. An amount or a date is never cut.
- Use one localized format for like values in a list. Use a date for a calendar day, relative
  time for recency and a full timestamp for an event someone must verify. Show the time zone
  when it changes the meaning, especially for schedules. Keep a date-only value on its day.
  Keep each amount with its unit or currency and use consistent precision within a column.
- A mark that lies over a picture, such as the pencil on a face, stands on an opaque ground.
- The window toolbar and the side panel share one set of keys: each tab of the panel is a key of the
  toolbar, raised while its tab shows and closing the panel when pressed again. The panel has a title
  and no tabs. The keys stand on one ground, links that lead out on another beside it. Opening the
  panel moves and resizes nothing in the toolbar. With less room it says less and keeps every key.
- A share of a whole in a key is a ring: a faint track and a round-ended line over it, in the
  icons' ink. Never a filled wedge inside an outline, which weighs more than the icons beside it.
  The line's round caps end on the share (`parts::capped_arc`): each end is drawn half a line
  short, so 88% leaves 12% open and the two caps only meet at 100%. Every ring that stands for
  a share is drawn so.
- A form's primary key stays lit while something is still to fill in. Pressing it goes to the
  first missed field and marks it (`view::field::ask_for`). It is disabled only when pressing it
  could not help: no permission, offline, a wrong value already marked.
- Lead with the answer while reading, the target and effect while deciding, and the way to
  recover after a failure. Use one primary action per task. Independently actionable requests
  keep their own decisions inside each card. Keep keyboard focus visible on one control as new
  requests arrive. Leave out counts and badges that do not help a decision.
- A visible change, such as a switch moving, is its own confirmation. Confirm results that
  happen elsewhere, such as a copy, export or remote write, and give the destination when useful.
  On failure, keep the input and give the reason and next step in place. If a write times out
  with an unknown outcome, say so and offer to check the result before sending it again.
- Put facts, figures, empty states and errors in their section's card. A page title, navigation,
  a list to pick from, dates, message times and the live thinking indicator may stand on the
  background. Keep execution steps, tool calls and elapsed time in the conversation panel.
  Keep the answer and any decision the reader must make in the conversation.
- Borders are few and never nested. No coloured left edge, no decorative icon, and no
  `icons::SPARKLES` for AI, skills or memory.
- Use the shared icons for system controls. Emoji in messages, reactions and avatars belong to
  their authors. Show the service and account for first connections, grants and account choices.
  Reserve numbering for ordered steps and items people can refer to by number.
- A row opening a detail has one press target across its width, a chevron and an accessible
  name. Use `list_row::pressable` or `list_row::boxed` inside a clipped list. A separate action
  such as Copy keeps its own hit area and must never trigger the row. A row toggling a setting
  exposes its value and toggles once. Static rows have no chevron or hover fill.
  Repeat a label in a hover hint only when the label is clipped.
- Nothing shifts on load, hover or selection, except a strip of glyphs that opens out the pointed
  one's name inside itself (`tabs::named`). The first load shows one still skeleton in the
  shape of the final layout, then the content. Data already held stays on screen instead.
- A dialog never opens another. Ask inside the same one, open the choice in place, or go to a
  next page with a way back.
- Keep pages, tabs and filters on the device. Check both reopening a pane and restarting the app.
  Restore a routine filter only for the same account and workbench. A reconnect keeps the
  current choice. An unknown filter opens All. If nothing matches, keep a way back to All.
- Long lists show the first few and "Show more", except those made for browsing (messages, mail,
  files).
- Charts use straight segments and square marks, and draw isolated points. Preserve an unreadable
  sample's place as a gap. Use a dash in text and copies, and announce an unknown value in chart
  hints and accessible labels. Show one hint per point. Only a measured zero may read as zero.
  Show a fraction only when both the amount and its scale are known. Apply the same rule to
  saved cards and history.
- At 1180 × 800 keep the title, navigation and primary action reachable. Scroll long records and
  lists inside the pane. Reserve horizontal scrolling for content such as wide tables and code.
- When a control goes, its state, API, translations and tests go with it.

Words people read can be selected and copied: in replies, cards, forms, questions, widgets,
settings and dialogs (`view/readable.rs`). A click on an answer or a row still presses it; a drag
selects its words. A card that moves is dragged by a bare part or its title. Keys, tabs, menus,
window titles and the remote terminal, which takes typing, are left out. A text drawn as a mark,
such as a line number, says `unselectable()` so it stays out of what is copied.

The usage bar at the screen's edge (`desktop/edge.rs`) shows one ring per CLI, using the lowest
remaining percentage among its enabled limits. Turning the wheel on the strip changes computers.
After the pointer rests on it for 300 ms, the 56-point bar widens as its rings move directly
into their providers' name rows. Each table has its final place from the start, so the card
changes height in one sweep and the resting pointer stays over it. The window keeps its size.
The preview opens in 940 ms and reverses in 540 ms, with a shorter return when interrupted.

The preview starts at half the narrow report width and fits longer labels up to 488 points.
The tables unfold in order. Each has a tinted header and one row per limit, with left-aligned
columns for the limit, reset and share left. Align the dividers across providers. When a
period is too long for the strip, use the short localized duration. Let long limit and reset
cells wrap within the preview. Another computer's name goes above the first provider.

Keep every enabled limit in the preview and scroll the tables together when the screen is
short. The wheel stays with the preview at both ends. A click opens the full report in 540 ms.
Keep the report and preview on opposite sides of the moving boundary.

## Scales the tests enforce

Corners come from `theme::radius`. Use XS (4) for small insets, SM (6) for inner controls,
MD (8) for cards and ordinary fields including selects, LG (12) for glass panels, and XL (16)
for the composer, onboarding card and Clay panels. Reserve PILL for capsules and circles.
Use the surface helper for the current look (`theme::glass_radius`). An inset highlight and
its enclosing curve share a centre. A clipped row uses an inside focus ring.
A test fails on a view that sets a corner with a bare number.

Only Flow renders glass, including the native material on supported desktop windows.
Solid and Clay use opaque surfaces even for dropdowns, hover cards, bookmarks and held tabs.
Their dialog backdrops dim without blurring. In Flow, settings and dialogs remain opaque.
Each surface ID must be listed in `theme::material`. The active look determines whether that
surface may sample its backdrop.

With the same palette, the three textures differ in edges, light and depth. Flow catches
light at the edges of floating surfaces and on primary keys. Solid uses flat paper, a fine
line on cards and a leading accent on selected rows. Its text tabs fit a 6pt corner into an
8pt track. Clay takes soft light from the upper left. Its raised pieces share a rounded foot,
while fields, tracks and selected rows press into the sheet. Compact desktop widgets keep
their relief inside the window bounds.

The texture selector shows a sample beside each name when the row has room. Keep each name
and its sample on one tab. Drop the samples before shortening the labels.

The Bot list selects a Bot, whether docked or in its own desktop window. Both placements use
the same sidebar and workbench state. Its conversations live in the right panel, under the Bot's
name in Overview. A narrow window opens the same list directly from the right panel key.
The conversation field and other selects share the same 32pt trigger and menu rows.

Expose one named menu to screen readers. Keep its rows in a focus group. A tap on the
backdrop can close the menu without making the backdrop a button. The same applies to
empty space that moves the caret in an editor. With a menu open, narrow the window until
its trigger disappears. Keep the commands reachable in a bottom sheet or dismiss the
menu and release the underlying controls.

One colour theme sets every colour of the interface (`theme::THEMES`). A theme is a paper and an
accent; `Tones` derives the page, sheets, words, icons, keys, switches and page light from the
two, at the same lightness in every theme. The light mode (system, dark, light) and the texture
(Flow, Solid, Clay) are separate choices and work with every theme. The owner's own colour makes
a whole theme the same way. Do not add a colour setting for one part of the interface.

Every resting icon is `k.c.icon_base`; `icon_muted` and `icon_faint` are the same colour. An icon
changes colour only with its state: chosen, success, warning, danger, or on a filled key. Brand
marks keep their own colours.

A model provider's mark stands on a tile (`theme::mark_tile`, drawn by `providers::brands::tile`):
a rounded square with the current texture, its corners continuous and meeting in the middle
of each side like a phone's home screen icon, 22 in a menu or a usage row, 28 in a list and 32 on
a setup card. The number of an answer in a Bot's question stands on the same tile at 20. Nothing
else does; every other icon keeps its own key or none. The small mark beside a model's name in
running text stays bare.

Sliders, progress bars and switches share a track (`theme::groove`), fill (`theme::groove_fill`)
and thumb (`theme::knob`). Flow and Clay catch light on the lip. Solid keeps the track flat.

The primary key, the last red key of a deletion and the lit send key use the texture's edge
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

The glass opacity setting moves the frost with the milk (`liquid::opacity`): below the default
both thin, so what is behind comes into focus, and above it the milk closes over the lens until
the sheet is all that shows. Changing the milk alone only made the glass lighter or darker. The
dimming behind a dialog is fixed, and the appearance page does not blur what is behind it, so a
change there is seen on the window itself. Glass shows what is inside the window, never the
desktop behind it: the window is opaque.

Primary keys use `theme::primary_fill`, a step deeper than the accent in light and lighter in
dark.

The one key component has two sizes. The standard key (32, or 40) is for a row of decisions (a
mail approval's Reject, Edit and Send email, or a form's Cancel and Save), a key beside a
field, and a list row's Install. The compact key (`Button::compact`, which is
`ControlSize::Mini`; `view::compact_off`, `panels::line_action`) shares a line with words or
capsules: the keys inside a reply bubble, the key on a strip that says what went wrong, the key at
the end of a settings row that changes one value, the key on a section heading. It is TextLink's
capsule (24 high, 10 of padding, 12/500, the ink over a 7% wash of it) with the ghost, danger,
disabled and loading states, and it is never the solid primary.

New, Copy, History, Restore, Refresh, Close and Download are icon keys wherever they stand in a
toolbar, a card's title or the end of a list row; their names go to the hover hint and to
readers. A key keeps its words when the action needs them, when it carries a count, or when it
decides something.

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
Start an ordinary card with at most three type roles for the title, body and secondary text.
Use a larger figure when the figure itself is the point of the card.
Running text sets itself (`app_spec::workbench`, `view/markdown.rs`): a sixth of an em stands
between Chinese or Japanese and Latin letters or digits, a number stays on one line with its unit,
and a finished paragraph doesn't end on a lone word. Never type a space to get the first.
Edges line up. Replies, the owner's messages, the date and the composer share one column
(`conversation::chat_column`); a scrolling list keeps the same inset on both sides, with the
scrollbar running inside it. In the Bot list the panel's title, the headings, the words of the
approval tray and the avatars start on one line, 16 in, and what ends a row (an unread dot, a
count, a heading's chevron) is centred in one 22-wide column (`sidebar::mark`); a longer count
grows to the left. The list's insets are the scroll viewport's own and 2 stand above the first
row (`LIST_TOP`): a bordered card on the edge the viewport clips at loses a line of its outline
when the display's scale puts that edge between two pixels.
Focusable controls use `theme::focus_ring` or a component that draws its own ring, including
`theme::well_state` and `list_row::boxed`. Give icon-only actions a translated name and hover
hint. Distinguish adjacent actions by their glyphs as well as their names.

One piece each: tabs are `view/tabs.rs` (24pt capsules in a 28pt sunken track, as wide as their
words, `compact` for a narrow pane), a text link is `link_capsule` in `view.rs`, a pressable
row is `view/list_row.rs`. In a Bot's reply a link to a file, or a named link to an app in
`APP_HOSTS` (`view/markdown.rs`, whole host names only), is a chip with that file's or app's
icon; any other page, an address written out in full and a link in a table stay underlined
words. A Bot colours words by what they mean, `[down 40%](tone:danger)`: `tone_ink` there names
the tones, each a theme ink, and there is no way to ask for a colour of its own. Everything in
a reply that is not plain words (a table, a code block, a `genmubot-card`) is as wide as the
reply's words, however short the sentence above it, and a table, a card, a formula or a diagram opens
the reply to its whole width. A chart gains height with that width and has a vertical axis (`Axis`): round steps
with their figures, a hairline at each, so it reads without pointing at it. Bars start at zero
and are one colour; only the one pointed at is darker. A formula (`latex`, or `$...$` in a line)
and a `mermaid` diagram are drawn at once; the source shows only when it cannot be drawn,
as a formula with CJK words cannot: that one keeps the key that previews it. While a reply is
still arriving, a formula that is not closed is held back. A drawing stops at 360pt tall and stands in the middle. Each of them, the answers to a question
and the lists on an approval card stand on `theme::inset`: a flat block with a little of the
theme's accent in it, so it parts from the bubble. A table's or code block's head wears a
second coat, and a field on it is filled with paper. An approval card lists what will be
written as names in one column and values right beside them (`approvals::facts`): where it
goes, then its title and words, then the rest. What else an item of a list carries stands in
a column to its right. An object or a list gets no line of its own, but
every value in it is said, and its keys stand on the card without a grey strip. Mail uses the
same list (From, To, Cc, Subject, Message), and the tool names and kinds of content that are
known are in the reader's language (`tool_name`, `part_kind`). A table keeps
short cells on one line, wraps the long ones, and scrolls by itself only when a column has no
room for four characters. Such a table has a bar along its foot, always there, in a lane of its
own under the last row; its frame stays where it is while the rows move, and since it has to
be pulled anyway it is as wide as its words ask, up to twice the bubble. A message that waits
in the queue is one line over the draft: its words, then what it waits for (Queued, Paused),
then its keys, which are icons 24pt across (an arrow up sends it ahead of the running turn, a
pencil, a cross) as the cross on the quoted reply under it is. A reply's Markdown table looks as a card's does, and a `diff` block as
a card's `diff` part does (`diff::render_body`), unless it is longer than that part shows. A quote, an empty state and a source line stand
on `theme::inset` too: no words lie bare on the bubble. A task list and a state on its own wear
the marks of the progress list below, not checkboxes or dots. Rows of a list on a card are
parted by a hairline (`panels::list_rows`). A
dismiss key (Cancel, Skip, Later) beside a primary or destructive one wears the Ghost look, as
`confirm_dialog` does; `scale_tests::dismiss_buttons_built_by_hand_are_ghost` checks the ones
built by hand.

A conversation reads turn by turn. A reply is at most 640pt wide (`REPLY_WIDTH`), about 41 CJK
characters to a line, and the composer shares its edges. Sentences of one turn stand 16pt apart,
a new turn 24. The date and time stand over a turn, never between a question and its answer: the
date on the first turn of each day, the time alone after an hour's silence. Every message bubble
uses `radius::MD` on all four corners, including while sending. The owner's bubble carries
`theme::accent_wash`, so what was asked is found again when reading back. While an answer
arrives the view follows it until the turn's question reaches the top, then stops, so the start
stays in view (`stick_bottom_stop_at`, once a turn); "Back to latest" follows again.
What a reply left behind (memory updated, a skill learnt, files changed) is a row of small
capsules on one line, which wraps only where it runs out of room. A reply someone stopped ends
on that line too: the word "Stopped", Continue beside it as a compact key, then what the reply
changed. A stopped reply with nothing written is that one line, no taller than the
question above it.

In one turn only the answer wears the row of keys (Reply, Copy, React, More and the time). A
short word on the way to it ("Let me look at that first"), and whatever a running turn said last,
goes without (`TimelineIndex::on_the_way`); a right-click or a long press still opens its menu.
It stands 8pt from what follows in its turn, where messages stand 16 apart. A question that was
answered is a sentence again, as large as any reply (`said_question`): the owner's answer is right
under it, so only another ending (Expired, Cancelled) is written beside it. A long one, or several,
shows its first line with "1/3" and a chevron. One that asked for a key or a command keeps its card.

What Bots say to each other is one quiet pill in the middle of the chat: their faces, a few words
and a chevron (`bot_exchange::line`), under the date like a turn of its own. It opens a card with
the two names in the middle of its bar and every message on the left, the speaker's name in the
bubble and the face at its foot.

A page's tabs use `tabs::named` in a single content-width track at the right, just before Close.
At 520pt of **pane** width and above, keep the selected name visible as a second tab opens
on hover. Measure the translated labels with `tabs::named_width`. If both names would crowd
the title, Back or Close, use glyphs with accessible names and hints for the whole strip.
Use the same compact layout below 520pt. Below 500pt move the strip under the title, still
right aligned. Keep Close in place. Tools go below the tabs, or beside the title on a page
without tabs if they fit. List filters stay with their list. A filter in a search field shares
its well and has a separate hit area. A routine filter strip has its own row. Keep its selected
name and count visible when the row can fit those and a hovered label (`tabs::named_width`).
Preserve accessible names and hints when only the icons fit.

In a Bot's reply a card's title is the key that keeps it (`title_chip`, `view/widget/answers.rs`).
Its data stands on cards of its own (`board`, `view/widget/nodes.rs`): a few short figures large
and side by side, or a table. Every table names all its columns. The names come from the Bot
(`heads`), and without them they are general but always true (Name, Amount, Value, Content,
Description). A table with one line, and the large figures, need no head. Keep names, states and
mixed content left aligned, including ordinary card and Markdown columns. In a column of
comparable quantities with the same unit, such as run counts or tokens in Usage, align the
heading and tabular figures to the right. Compare the last digit at both widths. The last column
takes the remaining room. A rule between columns runs unbroken from the names to the last line,
and one kind of content is one table, in one size of type:

- Figures (`Columns`): name, figure, and the note from the figure's brackets. Without room for
  the note's column it follows the figure, and the head names both.
- A comparison (`compare`): a first head line names the things compared, a second one the figure
  and note columns of each. Without room, each thing is a table of its own, in line with the others.
- A list (`roster`): name, description, amount. On a phone each name takes a line and the other
  columns stand under it, their heads too.

Progress is not a table and does not borrow its look: no columns, no head, no rules between
columns.

- Things with a state (`progress_list`) are gathered under it. The state stands once, with a mark
  in the shapes of `steps`: an open ring is to do, half filled under way, barred stuck, full with
  a tick done. Under it each thing has a line, with its figure named beside it (Budget $860). On
  a phone what is said of a thing goes under its name, in the same size. A list whose rows have
  no state, or more than four, stays a table.
- A share (`meters`) is a block that fills up, with its name and figure on it. A ring in a reply
  is drawn the same way; desktop widgets keep their rings.

How far one thing has got (a download, a plan's tasks) is a row of ticks (`working::ticks`), not
the rod: 3 wide, in the theme's colour, paler at the start and full at the head. The last tick
filled stands tallest (14), two on each side step down (11, 8) and the rest lie at 6; the two
ahead of the head take a little of the colour. At nothing and at all of it the row lies flat, and
on reaching the end a crest runs back from the last tick to the first. How much of a limit is
used stays the rod.

A Bot at work (`view/working.rs`) shows what it is doing in the theme's one colour, and holds
still under reduced motion:

- Thinking keeps the three dots. Using a tool swaps them for `call`: a dashed link and the tool's
  round tile. Every two seconds a dot with a tail runs from the avatar to the tile, an arc turns
  around the tile, the tile lights, a dot runs back and the avatar swells once. A new tool's tile
  slides up into place. The dots and tool share a 52 × 24 pt slot. The slot and phrase wrap
  together. When space is tight, omit the link and use a 28 × 24 pt slot for both animations.
  Keep the last message and status in place as tools or the reported model change. The live
  globe opens the browser inside the existing slot. A shortened model name has a hover hint.
- Several subtasks draw `fan` under the line. A running track shows activity, or a still clock
  under reduced motion. Elapsed time never determines a fraction. A successful track connects
  to the completed count. A failure shows an alert and stays out of that count. Show completed
  over total, including hidden tracks, and the final tick only when all have succeeded.
- A plan's steps are `trail` beside the checklist's name: a tick for each step done, a pill with
  a turning arc and its place (2/4) for the one at work, a grey dot for each ahead, joined by
  lines that fill as the plan moves on. A step done draws its pill in to a tick as the next opens.

In a widget, a card's heading stands on top: its title, or its source when it has none. Figures to
read stand on the card itself (`figure_group`), never on a second card; only figures to press are
keys. The rows of a list share their columns (`row_fit`). A figure is never broken in the middle.

A row with a control of its own is a setting, not a line of a table. A chart carries its own name. A Bot's question gives each answer a
numbered key of its own (`ChoiceGroup::apart`); options in a form share one
track. A chosen answer's number turns over: its tile takes the theme's colour and the figure the
ink that reads on it. Where several may be chosen that tile is the tick box, with no box beside it.
What a card asks and its answers are set as a reply's words are (15), each answer on a row 44
high. The last row of the list is where the owner writes an answer of their own, a pen where the
numbers stand: it is always there, with nothing to open, and lights as a field once typed in.
