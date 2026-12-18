# Bots

A bot is a long-lived contact: a name, an avatar (a robot with its own shape, tilt and colours, or an Emoji), an engine, an access tier, a set of connectors and its own working directory. Creating one asks for a name and an avatar, with an optional folder, runs no model, and inherits the main bot's engine and model settings.

## Main bot

There is always one. The server creates `genmubot` at startup if no main bot exists, preferring a signed-in CLI and otherwise an installed one, and it can be renamed and given another avatar like any bot. The owner can move the role to another bot from the bot menu or General settings. The main bot can't be hidden or deleted until then. It stands at the top of the list and is where the server talks to the owner: sign-in links arrive there. See [installing and signing in](runners.md#installing-and-signing-in).

Creating a bot asks only for a name, an avatar and, optionally, a folder. A new bot starts on the main bot's provider, vendor, model, strength and speed, and the owner switches them in the composer at any time. The next message hands over.

## Workspace

Each new bot gets a folder named after it (`Bot 2` and so on when the name is taken) in `Bot/` of the space folder (`~/Genmubot` unless Storage moved it, docs/space.md), mode 0700; a member workbench keeps them in `bot-workspaces/` beside its database. Renamed while idle, the folder takes the new name. It is a new Git repository on `main` with hooks and templates off. It is seeded with:

- `AGENTS.md`: the persona, who the bot is and how it talks and works. `CLAUDE.md` imports it, so all engines read the same file. Past 8 KB its page warns that engines given the persona in the guide see only the first 8 KB ([runners](runners.md)).
  It ends with a Personality block, Plain talk for a new bot (below).
- `MEMORY.md`: facts, the owner's preferences, decisions and progress. The bot keeps this itself.
- `skills/`: methods the owner teaches it, and ones it worked out over several tries and will need again, one file each. It corrects a skill when a step proves wrong.

Each thing lives in one of these, and how the bot should use them lives in none: `memory::note` sends the guide, with the persona inside it because many runs never read `AGENTS.md` themselves, at the start of a session and again when it, the persona or the bot's name changes, tracked in `memory_guide:<bot>`. Startup does not rewrite workspace files.

### Personality

Persona & memory has a Personality select under Persona: Not set, Plain talk (`plain`), Concise (`brief`), Technical (`expert`), Patient (`patient`), Playful (`lively`) and Careful (`careful`) (`client-rune/src/view/bot_details/notes.rs`). The choice is a block at the end of `AGENTS.md`, so every engine reads it and the owner sees it in the persona:

```
<!-- genmubot:personality plain -->
## Personality: Plain talk
- …
<!-- /genmubot:personality -->
```

`POST /api/bots/{id}/personality {"personality": "plain" | … | null}` rewrites only that block, or appends it, and `null` takes it out; the rest of the file is left as it is. It is written in the app's language as the seed persona is (Chinese, Japanese, English), runs under the checks of saving the persona (a bought or rented Bot and the cat have none; in a team only admins change a team Bot) and answers the whole Bot. The Bot list carries `personality` (the id, or `null` for no block or an unknown one) only for Bots whose persona the owner may change, and the select shows only then. A new Bot is seeded with Plain talk; Bots made before keep their persona and show Not set. A resumed session is told the persona changed, as after an edit by hand. `fleet::about` (the intro `bot_list` shows) leaves the block out (`server/src/personality.rs`).

## Messages

In a team Bot that allows private chats, use **New chat** to start another private development
conversation. Each conversation has its own writable workspace. An existing conversation keeps its
workspace for follow-up tasks. Clone and use a different feature branch in each conversation to
develop in parallel. The task's results show its workspace changes, observed checks, and the PR
with the project's existing preview when one is configured.

`POST /messages` saves every message with its own request ID before work starts. A personal Bot runs one task at a time. Connector results and routine runs have their own `origin`.

During a one-on-one task, the send key shows what happens next.

- **Add to this task** offers plain text to the active run in the same chat. The server checks the task ID, sender, and execution scope. The single reply follows the last acknowledged addition. If the run finishes before the input is picked up, it stays in the normal queue.
- **Queue message** (Alt+Enter on desktop) waits for a separate turn. Attachments, references and engines without live input also use this path. Edit or remove pending messages above the composer. With an empty input, Up edits the latest pending message.
- **Interrupt and add** stops the current command. Promoting an existing message does this in a single transaction that preserves the original attachments and request ID. **Stop** pauses that sender’s pending messages in the same chat. Resume them individually.

An open approval stays actionable. A direct answer to an open question keeps its usual behavior. Unconfirmed deliveries stay paused for review after a disconnect or restart. This prevents automatic replay of an input the engine may have received.

In a personal workbench group chat, a member can propose another Bot with `room_invite {bot}`. Only the workbench owner can approve that invitation. The invited Bot joins last, within the 2–6 a room holds, and receives recent messages and shared attachments when called into the discussion.

A room member with no session to resume, after an engine switch for example, hears the room's earlier lines in order rather than a handoff of only its own turns.

Work that takes more than a few minutes goes to a background run: the Bot calls `background_start {task, title}` and its turn goes on at once (`server/src/fleet/background.rs`). It is a delegation to the same Bot with the asking turn's scope ceiling, author and daily cap, queued in a tab of its own (`bg:<task>`) that no list shows. It runs beside the Bot's other runs, without the workspace lock or a checkpoint, and a Bot keeps at most three going. The conversation shows In the background with Stop for each; a message sent there, or stopping that turn, leaves it going. Its last reply comes back as a `report` turn in that conversation, so the reply shows, the owner is notified and the next turn knows it.

Asking another Bot works the same way (`bot_ask {bot, task}`, `server/src/fleet/delegation.rs`). `bot_list` gives each Bot's `about`, the first 200 characters of its `AGENTS.md` without headings (empty for a Bot bought on the market), so the asking Bot can tell who suits a job; a new Bot's greeting writes its duties at the top of that file. The guide tells a Bot to suggest the other Bot to the user first and ask it once the user agrees, then say who answered and put the answer in its own words. The returned `report` shows the question as a quote above the reply.

Before changing how Bots are told to talk (the guide in `server/src/memory.rs`, the seeds in `server/src/bot_config.rs`), replay the conversations in `tests/talk/scenarios.json`: `python3 scripts/talk-eval.py` (add `--engine claude,codex --runs 5` for more). Each run seeds a fresh workspace through the ignored test `memory::tests::replay_workspace`, prepends the note a fresh session gets (`memory::note`: the guide with the persona, `MEMORY.md`, the currency and the app language, which a scenario's `language` sets, else `--language`) to the message, runs the CLI read-only as a local Read-only Bot does (Claude with an empty `--setting-sources`) with your own login, and scores the reply by regexes, a length cap and a yes/no judge (`claude -p`). It prints passes per scenario, e.g. `2/3`, with the failing replies; `--dry-run` prints the prompts instead and asks no model. The test `talk_eval_replays_what_a_fresh_claude_turn_sends` keeps that note equal to what the turn renderer (`TurnInput`) gives a fresh Claude turn; the runner's connector directory and Genmubot's MCP tools are not part of the eval. Add a scenario with each new talk rule.

A CLI that stays after the model has finished its turn, like Claude Code waiting for a shell it started with `run_in_background`, is given 30 seconds (`LINGER` in `server/src/runner.rs`); then the run ends as completed and its process group, that shell included, is killed.

Ordinary member chats with the same Team Bot can run at the same time in independent conversations, subject to the execution node's existing slots. The public chat and each private tab keep their own message order. Administrator, routine and other work that needs the whole Bot waits for active conversations to finish. Later chats also wait behind that work.

What a run picks up is decided when it leaves the queue:

| `continuation` | When |
|---|---|
| `native` | The engine can resume its last session. However long it grows, the CLI compacts it itself, as Claude Code and Codex do. On a personal Claude Code Bot it can be a copy of that session cut back to an earlier reply (below) |
| `handoff` | No session to resume, for example after an engine switch, the last turn ended over 14 days ago (Claude Code clears old sessions after 30 days by default), or the session holds a turn the owner deleted and no cut can leave it out. Up to 48 KiB of recent turns go in as background, marked as not to be executed again. Each is the message as the Bot was sent it, with its file paths, quotes and author, and the final reply; a routine run or check is the message as shown, without its note on running unattended. A message over 16 KiB keeps its start and end. A failed or interrupted turn is marked as unconfirmed, and a failed one's reply as an error. A message added while a turn ran is shown as part of that turn, or as its own once that turn is left out. The newest stay whole; only the oldest that fits is cut. Deleted turns, compaction and fork summaries made before a turn they cover was deleted, and checks or group turns with nothing to say, are left out; a message that interrupted a deleted turn is carried as shown |
| `fresh` | Nothing before it |

Retry of a turn that failed, was cut off or was stopped sends its message again with `retry_of`. The server takes the old turn out of the chat in the same transaction and marks it `retried` in its message payload: it is left out of handoffs like a deleted turn, but its session is still resumed, so the Bot goes on from where it stopped. A turn that was answered (Regenerate, Edit) is deleted by the app before the message is sent again, and the Bot forgets it. A retried turn sent with files stays in the chat.

No turn the owner deleted reaches a run: not in the session it resumes, not in the part of a session it forks, not among the turns it carries, and not inside a summary or an interruption note made from it before it was deleted. Group conversations, files a Bot wrote and text the owner quoted are outside this. Before resuming, a run follows the session back by its ID to the turn that started it and checks every turn that ran in it since, in the order they ran: a turn stopped in the queue, one that ended before its engine started or one a backup engine answered does not end the check early, and a turn sent earlier but run inside the session (a report held while an approval was open) is still checked. A summary records how far deletions had got when it was made (`mark` in its payload): once a turn it covers is deleted later, it is neither resumed nor carried again, and handoffs and later summaries walk past it to the turns before it. Closing a tab counts as deleting its turns, so a tab forked from it starts its next turn without the fork summary. A message that interrupted a turn was sent with a note on what that turn was doing; its payload names that turn and the ones its own note named (`halted`), and once any of them is deleted the message goes in as shown. A turn deleted after a run was planned, or after a message that interrupted it was sent, still reaches that one run.

A personal Bot on Claude Code 2.1.351 or later, running on this computer outside a group, keeps its session when its newest turns were deleted (Regenerate, Edit, Delete) or answered by a backup engine. The next run starts `claude --resume ID --resume-session-at UUID --fork-session --session-id NEW`: a new session holding the old one up to the Bot's last reply before those turns. Turns a backup answered go in as background, as in a handoff; deleted ones do not. The cut is taken only after a reply that ended its run cleanly and was saved whole, where every turn left out ran after it and every turn kept ran before it. The payload records it as `cut` (`from`, `at`, `id`, `left_out`), and every later run checks, in the order turns ran, each turn its session holds, through every cut, back to the turn that started the first session. A deletion further back, a turn that ran out of order, a reply that failed, ends in a tool call or was not saved whole, or a fork the CLI refuses hands off instead; a refused fork does so within the same turn, and a message sent before the model starts answering joins the run only after that. Codex, the built-in HTTP runners and the other CLIs hand off as before.

Changing engine needs an idle bot and leaves the chat as it was. Each task keeps the engine and project it started with.

The model, thinking strength and speed are per bot, picked in the composer. A new model or strength applies from the next run in the same session. Moving to or from a [vendor](runners.md#vendors) starts a new session.

## Access tiers

New owner-created bots default to Full. Upgrading local chats proposes the widest access found in those chats, or Full when no policy is recorded; the owner chooses the tier before creation. Bots from the market or a package file start with Workspace access, no connectors and computer use off. Switching a bot to Full asks for confirmation in the UI. What each tier means for each engine is in [runners](runners.md). Connector writes wait for approval at every tier, and a read-only bot cannot request them.

## Telegram

Connect Telegram opens Telegram's own create-a-bot window with the name filled in. One tap there makes the owner's bot and connects it, and whoever tapped is its owner, so there is no pairing step. This is Telegram's Managed Bots, where only one "manager" bot can read the new token. Its token can't ship in a self-hosted program, so an optional relay (default `https://telegram.genmubot.com`, overridable via `GENMUBOT_TELEGRAM_RELAY`) holds it: the program picks a secret, puts its hash in the suggested username, and claims the bot with the secret. The relay keeps two ids per bot, passes the token through, and never sees a message. Whoever runs that relay can read the tokens of every bot made through it, so self-hosted users can point `GENMUBOT_TELEGRAM_RELAY` at their own relay or fall back directly to a `@BotFather` token. A username edited in that window can't be matched, so nothing connects and the owner taps again. Telegram leaves people in the manager bot's chat after Create, so the manager sends them to their new bot, and answers anything said to it the same way.

The Telegram bot wears the Bot's name and avatar. Telegram takes only a JPEG and avatars are vectors or emoji, so the desktop client draws the picture (`telegram_photo` in `client-rune/src/art.rs`) while the Bot's Telegram settings are open, whenever `look` differs from what was last sent. A change made with them closed goes across the next time they open.

When the Worker can't be reached, the same place falls back to a token from `@BotFather` and a one-use pairing link. The token sits in the credentials file, never in the database or the logs. Genmubot has no public address, so `server/src/channels/telegram.rs` long-polls `getUpdates` and sends over the same outbound connection. `GENMUBOT_TELEGRAM_API` and `GENMUBOT_TELEGRAM_RELAY` replace the Telegram and Worker addresses for tests.

The pairing link carries a one-time code; the private chat that opens it becomes the only one heard, and everything else is dropped without an answer. A message there goes through `bot_workbench::send` and can answer an open question. On a personal Bot it goes to the newest open question, in the main conversation or in an open tab a routine has run in (a check's own, whoever asked there, also after its routine is deleted), and answers it, as when checks asked in the main conversation and each question replaced the one before (`channels::inbound_tab`); with none open, it goes to the main conversation. External channels keep their own interruption behavior.

What goes back comes from reading `events` from a saved cursor, so nothing is lost across a restart: final replies to Telegram's own messages, files, questions as numbered text, a line when an action waits for approval, and what routines found. Findings of a check that talks in its own tab are sent too; a reply to one goes to the main conversation, which did not see it (the Bot can find it with `chat_search`). Work started in the app stays in the app. Approval itself happens in the app.

## Memory

A bot's memory is `MEMORY.md` in its workspace, editable in its card. Saves carry the text they started from, because bots write there too; a save over newer text gets a 409, and saving again overwrites knowingly. Bots on the owner's own folder have no such file. A new session is given the first 8 KB; past that the bot is told to merge and prune before it adds more.

A session goes on until it is left for two weeks, and the engine compacts it as it grows. Genmubot's notes (the guide with the persona, memory, and the language and currency the owner chose) ride on a session's first message and again when they change, and so does the connector directory on the Claude Code and Codex CLIs; the other engines are told the directory every turn. A compaction keeps only the engine's own summary of them, so after Claude Code or Codex compacts a session (`compact_boundary`, or a finished `context_compaction` item) the next turn carries them once more. The built-in HTTP runners keep each of Genmubot's notes whole, shared memory and the other once-per-session blocks included, through their own compaction and when a long saved session folds (`memory::compact_notes`). Cursor, OpenCode, Antigravity and direct `codex exec` runs report no compaction. For anything else said before, in any tab, a bot has `chat_search`: one word or phrase, matched as written, newest first, over the owner's chats with any of their bots, each hit naming the bot, so a new chat finds what another bot did. A bot from the market and the cat search only their own, and no other bot finds the cat's.

Shared memory lives in `app_settings`, edited in Settings, and bots add to it with `memory_share`. It rides on the prompt so resumed sessions receive changes without rereading `AGENTS.md`. Each bot gets it at the start of a session and again when it changes, tracked by a hash in `memory_seen:<bot>`. Bought and rented bots neither read nor write it.

## Routines

A routine can also run once: `routine_create` with `at` (`YYYY-MM-DD HH:MM`, local) stores the schedule `@once` and that time as its next run. After it runs, the scheduler turns it off and the card says Once · done; one that could not start (its last run still going) tries again a minute later. The guide tells a Bot that says it will check back later to set one there and then.

Bots create routines in chat with `routine_create`: a name, a five-field cron in the machine's time zone, and a prompt. The bot's Routines page shows them as cards to pause, run now or delete. Each card keeps its last 20 runs. A routine set to Only when there's news is a check: its prompt asks for a fixed marker when there is nothing to report. Only a successful quiet run whose entire trimmed reply is that marker is removed from the chat by `routines::settle`, so a check that finds nothing leaves no noise. On a personal Bot, a check that repeats, on a schedule or a watch, talks in a tab of its own (`routine_threads`, opened by `routines::scheduler`): its first run opens the tab, named after the routine, and each run resumes that tab's session, not the main conversation's, so its prompt has to make sense on its own. Renaming the routine renames the tab unless the owner renamed it. Closing the tab forgets what it said, and the next run opens a new one; pausing or deleting the routine stops it. Deleting the routine leaves the tab, and turning Only when there's news off keeps the routine there. A check runs alone, so messages sent meanwhile to other tabs or from Telegram start after it. Allow for this conversation given in another tab does not reach the check's tab: a step that needs approval shows a card there, and the Bot waits until it is answered in the app or six hours pass. Other routines, one-off routines and Team Bots' routines run in the main conversation. There are no incoming webhooks, because the server has no public address. There is no form for writing one. Each run is an ordinary message from the server. Slots missed while the backend was off or the computer asleep run once when it is back; a run ten minutes or more behind its slot tells the bot the slot and the delay.

The run's prompt (not what the owner sees) adds that nobody is watching: no progress talk, no stopping to ask, finish every part it can, do what its last paragraph promises. An Only when there's news run gets only that; any other ends with the report order: the result, then what could not be confirmed, then questions, then what it changed with links (`UNATTENDED` and `REPORT` in `server/src/routines/scheduler.rs`).

A routine can watch a file or folder in My files instead of the clock (`watch` in `routine_create`, kept in `routine_watch`): about a minute after someone other than the Bot changes it, or puts a file in the folder, it runs once and is told what changed and who changed it. See [docs/space.md](space.md#handing-off-to-a-bot).

A routine pauses automatically after three consecutive failed runs. The first failure and the automatic pause notify the owner through the desktop client and Telegram; the second failure remains in the run history without another alert. A successful run clears the count, while a user stop or an interrupted run does not add a failure. Its settings card shows the last error and a resume button. Resuming clears the failure count and waits for the next scheduled time; it does not replay missed slots. A routine cannot queue another copy while one is queued or running, and an automatically paused routine must be resumed before it can run again.

## Everyday actions

Reading a personal Bot conversation acknowledges its delivered replies through the displayed message on all devices connected to the same primary. Other conversations keep their dots. Clicking an idle personal Bot with an unread reply opens the conversation that reply is in.

Pin, group, mark unread, rename, hide and delete are in the bot menu: right-click, or long press on touch. Deleting is refused while the bot is busy; it hides the bot and keeps its data.

## Islands

What is minimized hangs like a bookmark on the open panel's right edge, one under the other, and on the window's left edge when nothing is open. A phone shows them as a row at the top of the list. Right-click, or long press on touch, gives rename, icon, Ask AI to change, pin, clear and delete, and Bot and Trade have no menu. Pinned ones hang first, above Bot. The owner's bar (settings, local chats, usage, connections) is not part of any panel: it stays at the bottom left whether a panel is open, resized or minimized. An island is a program a bot wrote (see [widgets.md](widgets.md)): the owner asks through the pill's + or the Ask AI to change box, the words go into the chat as an ordinary message, and the bot answers with `island_save`. Pressing a pill draws the widget with the client's own parts. With room beside, it goes into a second column and the first keeps its size; the second column's panels share its height, as many as fit with the oldest giving way. Without room it takes the open panel's place. A panel's title bar drags it into the first column, and its minimize button closes only that panel. Bookmarks don't combine. Every island looks like Genmubot whatever was asked for: a program can only return the app's parts, which carry no colors or sizes of their own. New requests go to the Main Bot, changes to the bot that made the island, and a deleted bot's islands pass to the Main Bot. An island's name is up to 24 characters and its code up to 256 KB. The Bot list is the app's own pill and can't be deleted.

The + at the end of the bookmarks opens a dialog: say what you want, or pick a template (Matches, To-do, Schedule, Markets, News, Habits in `client-rune/src/view/island_dock/prompts.rs`). A template goes to the Main Bot as an ordinary chat message telling it to ask its questions once. Above the composer, a skip button sends Skip, and the bot designs for common needs instead.

Clicking a bot's avatar, on the title plate or on one of its messages, opens its settings in This conversation, the panel right of the chat (`client-rune/src/view/chat_side.rs`); a phone, which has no such panel, raises them as a sheet. They open on a list of pages; beside the chat the one chosen unfolds under the list, above the task list, and the panel grows to hold it (choosing it again folds it), while the phone opens it under a way back: Profile, Persona & memory, Space, Permissions & apps and Routines, plus member conversations for an admin on a shared team Bot (`client-rune/src/view/bot_details.rs`); the cat shows only Profile. The persona and memory are read whole, in sections, and the section being edited is saved.

The owner has an avatar too, set in General settings: an Emoji kept on the server, so every device shows the same one, or the Me tile when none is set. It sits to the right of their messages and in the owner bar. General also hides either side's avatars from the chat. That choice belongs to the device, like the theme.

A bot asks through its `ask_user` tool, never in prose. The questions wait as a card in the chat: pick one or several options, type an answer, or skip. The answer goes out as the owner's next message and anything the model adds after asking stays hidden, so the card is its last word. Replying in the composer answers too and closes the card; asking again replaces it.

On a phone there is one page at a time. The back gesture leaves a chat or page for the list, a held row or bookmark opens what right click opens, Return starts a line and the arrow sends, and the page shrinks to what the keyboard leaves: the iOS shell folds the keyboard's overlap into the bottom safe-area inset (`client-rune/src/phone.rs`).

There is one cat, the one to ask how Genmubot works (`server/src/cat.rs`). The first time the owner's bots are listed, once there is a Main Bot and the app has said its language, it is already among them with a greeting; Ask Kitty in the avatar menu brings it back. Its coat comes from a hash of the GenmuID account (of its own id before one signs in), so every computer on the same account has the same cat, the face never matching the body. It runs on the cheapest model, without apps or routines, can't be deleted or sold, and its look and permissions can't be changed; hiding it is the way to send it off, and Ask Kitty brings the same cat back. A heart gets a purr with no model behind it, and in a room it says only meow. Its art is the `shape_13` robot, which the picker and `valid_shape` leave out; `moves: "ears"` splits the ears so they move alone, and it dozes while working.
