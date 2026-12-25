# API

Same-origin JSON. Every non-GET needs `x-csrf-token` from `GET /api/bootstrap`; the token changes each time the server starts. An unknown Host or Origin gets 403 even on GET, there is no CORS, and errors are `{error}`. Bodies are capped at 64 KiB unless noted. Output from bots and services is untrusted text.

## Workbench

| Method | Path | Notes |
|---|---|---|
| GET | `/api/bootstrap` | `{csrf_token,connectors,runners,redirect_uris,cli_jobs}`, no bot or task content. `cli_jobs` carries live sign-in links, so it is polled, never stored |
| GET | `/api/readiness` | Which CLIs are on PATH. Looks at files only; runs nothing |
| GET | `/api/usage?days=N` | Tokens and estimated cost from local records. Default 30 days |
| GET | `/api/usage/limits` | `{empty,bars,groups}`, worded for the menu bar and tray: `bars` has each provider's lowest account-wide window and colour, `groups` every limit with its rows. Each CLI is asked again 5 minutes after an answer, 15 seconds after a failed or empty one, and at once after a sign-in, sign-out or upgrade; a request that starts a check waits up to 10 seconds for it (`server/src/limits.rs`) |
| GET | `/api/usage/storage` | `{kinds,free}`: bytes of Genmubot's own data by kind (`bots`, `space`, `chats`, `usage`, `backups`, `other`), each counted once and links not followed, and what the disk holding the data folder has left. Measured on each request; the CLIs' own records are not counted |

## Bots

| Method | Path | Notes |
|---|---|---|
| GET, POST | `/api/bots` | POST `{name,avatar_shape?,avatar_emoji?,avatar_angle?,avatar_body?,avatar_face?,avatar_material?,provider?,project?,idempotency_key?}`. Without `project`, the bot gets a new private workspace. Without `provider`, it takes the main bot's provider, vendor, model, strength and speed |
| POST | `/api/cat` | `{name}`. Opens Ask Kitty. Returns the same help identity on subsequent requests so the conversation keeps its history. |
| GET | `/api/bots/:id` | `{bot}` |
| PATCH | `/api/bots/:id` | Any of `name`, `provider`, `access`, `confirm_full`, `connectors`, `widgets_enabled`, `computer_use`, `backups`, `daily_tokens`, `avatar_shape`, `avatar_emoji`, `avatar_angle`, `avatar_body`, `avatar_face`, `avatar_material`, `pinned`, `group_id`, `unread`, `hidden`, `main`, `model`, `effort`, `speed`, `vendor`. On personal workbenches, the legacy `unread` field changes the manual bookmark only. `widgets_enabled` is a boolean and defaults to `true`. `main` only takes `true`, and the old main bot gives way. Changing engine or vendor needs an idle bot. `avatar_shape` is `shape_01`…`shape_30` except the cat's `shape_13`, `avatar_angle` -45…45, the two colours `#rrggbb` or empty, `avatar_material` empty (plain), `glass` or `felt` |
| DELETE | `/api/bots/:id` | Refused while busy. Hides the bot and keeps its data |
| GET, POST | `/api/bot-groups` | POST `{name}` |
| DELETE | `/api/bot-groups/:id` | |
| GET | `/api/bots/:id/chat?after=N` | `{bot,entries,tasks,actions,next_cursor,has_more,team_read}`, 250 entries a page. Poll with `next_cursor`. A receipt point includes `tab`, `cursor` and `needed`. |
| POST | `/api/bots/:id/read` | Acknowledge the displayed `{tab,cursor}` on this reader’s devices. `{unread:true}` sets a manual bookmark. |
| POST | `/api/bots/:id/messages` | `{content,request_id,attachment_ids?}`. The same `request_id` with the same content returns the original; different content is 409 |
| GET | `/api/bots/:id/memory` | The bot's `MEMORY.md` as `{text}`. 404 for a bot on the owner's own folder. Edited in the space (docs/space.md) |
| POST | `/api/bots/:id/personality` | `{personality}`: `plain`, `brief`, `expert`, `patient`, `lively`, `careful` or `null`. Rewrites only the Personality block at the end of `AGENTS.md` ([bots](bot-workbench.md#personality)) and returns the bot, which carries `personality` where its persona may be changed. 404 for a bought, rented or special bot |
| GET, POST, DELETE | `/api/bots/:id/telegram` | POST `{token}` checks it with Telegram. All return `{telegram:{username,link,paired,error,look}\|null}`. `link` is the pairing link until a chat opens it |
| POST | `/api/bots/:id/telegram/look?look=` | Body is a JPEG. Sets the Telegram bot's name and picture, and remembers `look`, the state they were drawn from |
| POST | `/api/bots/:id/telegram/create` | Returns `{link}`, Telegram's create-a-bot window. The bot connects by itself once the owner taps Create, with the owner already paired |
| GET | `/api/memory` | Memory every bot shares, same shape, 8 KB at most. Bought and rented bots don't get it |
| GET | `/api/search?q=` | `{hits:[{entry_id,bot_id,from,text,created_at}]}`, the newest 30 messages holding the words, across every bot and group. `text` is a snippet |
| GET | `/api/bots/:id/search?q=&thread=` | `{hits:[{entry_id,task_id,from,…}]}`, every message of one conversation holding the words, oldest first. `thread` is as in `/chat`; none is the first conversation |
| GET | `/api/tasks/:id/events?after=N` | Raw events for one run |
| POST | `/api/tasks/:id/stop` | Stops the task and its delegated descendants, including when the source task has already finished; pending questions/approvals are closed |
| DELETE | `/api/bots/:id/computer-grants` | `{computer,app}`, returns `{grants}` |

Each message owns one task. A bot runs one task at a time. A message the owner sends during an ordinary chat run in the same tab stops that run and continues the same conversation instead of waiting; anything else waits in order (see [bots](bot-workbench.md#messages)). `tasks` in a chat page always includes the bot's latest task, even when no entries are new.

The first bot is the main bot. The main bot cannot be hidden, and it cannot be deleted while other bots exist. A notice (`origin: "notice"`) is a message from the server, shown in the chat, that never runs.

`entries[].kind` is `user_message` or `task_event`. `message.continuation` is `native`, `handoff` or `fresh`.

In a one-to-one chat, `tasks[]` says which turns are between Bots: `exchange: {bot,name,job}` on every turn of a job another Bot handed this one, `reported` with the same fields on a turn that brings back what another Bot did, and `asked: [{bot,name,job}]` on a turn that handed jobs out. `GET /api/bots/{id}/exchanges/{peer}?limit&job` gives what the two said: `{bots,messages,older,limit}`, oldest first, the newest 50 jobs unless `limit` or an older `job` asks for more. A message is a job (`text`) or its answer (`status` `running`, `waiting`, `completed`, `failed` or `stopped`, with `text`, `reason` and `files`).

Controlled tool operations use `tool_call` events with `{tool,access}`, followed by `tool_result` with `{call_id,status,action_id?}`. `call_id` is the initial event ID. Pending approval is not success; `connector_action_finished` links its final outcome by `action_id`. Raw native CLI events remain separate observations.

## Collaborations

| Method | Path | Notes |
|---|---|---|
| POST | `/api/rooms` | `{"members":["lead-id","worker-id"]}`. Supply 2–6 distinct Bot IDs from one workbench, lead first. The name is optional. Omit `mode` or set it to `"commander"`. |
| POST | `/api/rooms/:id/members` | Replace the full `members` list while idle or after delivery. The first member leads. To upgrade an inactive legacy discussion, also send `"commander":"lead-id"` matching the first member. |
| POST | `/api/rooms/:id/coordination` | Send the current `plan_id` and an `action` of `start`, `pause`, `resume`, `retry` or `approve`. For a single failed or cancelled task, include its zero-based `index` with `retry`. Stale plans return 409. |

Read history and send requests through the Bot chat and message routes using the room ID. Only the lead receives new messages. To request a summary, ask the lead in chat. The owner manages membership directly.

Earlier discussions retain their history. To continue in one, choose the lead explicitly, for example with `{"members":["a","b"],"commander":"a"}` on the members route. This keeps pending discussion messages from being replayed to the new lead.

## Engines

| Method | Path | Notes |
|---|---|---|
| GET, PATCH | `/api/settings` | `{version,os,origin,data_dir,keep_awake}`. PATCH `{keep_awake?,owner_avatar?}`: an allowed emoji, or empty for none. `/api/bootstrap` returns `owner_avatar` |
| GET | `/api/providers` | `{providers,vendors,presets}`. Each provider adds `signed_in` (null when the CLI can't be asked), `account`, `models`, `preferred`, `hidden`, `added` and `color`. A preset is `{id,name,engine,keys_page}`. Uses each CLI's own status and model listing and starts no model. Startup asks once ahead; later listings reuse the last answers and, once those are 5 seconds old, ask again in the background for the next listing (`RECHECK` in `server/src/providers.rs`); the open providers page reads the list every 3 seconds, so a sign-in made in a terminal shows within seconds. A model list Claude, Cursor, Antigravity or OpenCode gave is kept 5 minutes (`FRESH` in `server/src/providers/discovery.rs`) |
| PATCH | `/api/providers/:id` | `{preferred,hidden,added}` for a CLI or a vendor. A vendor also takes `{efforts,fast}` |
| POST | `/api/providers/:id/install` | Runs the vendor's installer, then signs in. 409 if it is installed or already busy |
| POST | `/api/providers/:id/login` | Starts the CLI's own sign-in. Claude, Codex and Cursor are asked every 2 seconds meanwhile; once one reports the sign-in, its CLI is ended and the job is done |
| POST | `/api/cli-updates` | Upgrades every CLI in bootstrap's `cli_updates` (`{id,name,current,latest}`), one after another, as `upgrading` jobs. 409 when none is behind or one is busy |
| POST | `/api/providers/:id/login/code` | `{code}`, handed to the waiting CLI's stdin |
| DELETE | `/api/providers/:id/job` | Cancels and kills what the job started |
| POST | `/api/vendors` | `{name,engine,base_url,api_key?}`. `engine` is `claude` or `codex`. Tries the key on save and reads the models from the address; a failed check is kept in `error`, not refused |
| PATCH, DELETE | `/api/vendors/:id` | A blank `api_key` keeps the old one. With a preset's id, PATCH `{api_key}` is all it takes and creates the vendor. Deleting returns its bots to the CLI's own model. The key never comes back, only `has_key` |

## Files

| Method | Path | Notes |
|---|---|---|
| GET | `/api/bots/:id/attachments?status=draft` | Sent files; `status=draft` for unsent ones |
| POST | `/api/bots/:id/attachments?filename=&request_id=` | The body is the raw file, up to 25 MiB |
| DELETE | `/api/bots/:id/attachments/:file` | Drafts only |
| GET | `/api/bots/:id/attachments/:file/download?inline=` | Drafts and sent files of this bot |
| GET | `/api/bots/:id/background?v=` | The bot's chat background; `v` is `background` on the bot |
| POST | `/api/bots/:id/background` | The body is a PNG, JPEG, GIF or WebP, up to 10 MB; returns the bot |
| DELETE | `/api/bots/:id/background` | Removes it; returns the bot |
| GET | `/api/bots/:id/files?path=` | One directory of the workspace |
| GET | `/api/bots/:id/files/download?path=&inline=` | Confined to the workspace |

Downloads are `application/octet-stream` with a fixed attachment name. `inline=true` applies only to PNG, JPEG, GIF and WebP; SVG can carry scripts, so it is always a download.

## Routines and approvals

| Method | Path | Notes |
|---|---|---|
| GET | `/api/bots/:id/routines` | Includes `failure_count` and `last_error`; three consecutive failures disable the routine |
| PATCH, DELETE | `/api/routines/:id` | PATCH `{enabled?,quiet?,name?,prompt?,schedule?,at?,watch?}`, with at most one of `schedule`, `at` and `watch`. Enabling resets failures and schedules the next future slot. A new `name` renames a check's own tab unless the owner renamed it. A quiet routine stays out of the chat unless it has something to report |
| POST | `/api/routines/:id/run` | Run now; refuses overlap and requires a failure-paused routine to be resumed first |
| GET | `/api/routines/:id/runs` | `{runs:[{task_id,thread,status,at,finished_at,duration_ms,error,reply}]}`, the last 20. `thread` is the tab the run is in, `""` for the main conversation. `status` is `silent` when a quiet routine had nothing to report |
| GET | `/api/islands` | Names and versions, no code. Each has `manifest`, `approval:{needed,granted,asks}` and, if it needs any, `secrets:{name:filled}`. Widgets are described in [widgets.md](widgets.md) |
| PATCH | `/api/islands/:id` | Any of `name`, `emoji`, `pinned`. Answers with the list, pinned first |
| DELETE | `/api/islands/:id` | Also forgets its secrets |
| GET | `/api/islands/:id/code` | `{code,version,kept}` |
| POST | `/api/islands/:id/data` | What the widget keeps, any JSON up to 256 KB |
| POST | `/api/islands/:id/sources/:name` | Required body `{version}` from the loaded `/code` response; returns `{data}`. Missing version is rejected, a changed version returns 409 before fetching. 403 `needs_approval` or `needs_secret:<name>` until the owner allows it or fills it in; 403 when the widget's Bot has not been given the connector or the mailbox |
| POST | `/api/islands/:id/image` | `{url,version}` → base64 JSON string, up to 4 MB. HTTPS only; checks the current widget version and Bot network permission before fetching |
| POST | `/api/islands/:id/approve` | `{version}`; 409 if the bot changed it since |
| PUT, DELETE | `/api/islands/:id/secrets/:name` | `{value}`, one line up to 4 KB. Never read back |
| POST | `/api/islands/:id/request` | A connector write the owner confirmed in the panel: `{connector,method,path,query,body}` → `{reply}`; 403 when the widget's Bot has not been given the connector or the mailbox |
| GET | `/api/actions/waiting` | `{actions}`: up to 20 approvals still waiting across Bots, oldest first, each as in a chat's `actions` plus `home`, the Bot whose row leads to it. No questions, nothing expired, nothing of a sleeping or deleted Bot |
| POST | `/api/actions/:id/approve` | `{payload_hash,always?}`. Runs the stored request, never one sent with the decision |
| POST | `/api/actions/:id/edit` | `{payload_hash, changes:[{at, value}]}`: approves a connector write (an HTTP POST/PUT/PATCH/DELETE or an MCP tool call) as the owner changed it. `at` is a JSON pointer under `/body` or `/query` to an existing text, number or yes/no of the same kind; text over 2000 characters stays. The changed request passes the submission's checks again, is stored under a new hash and runs once |
| POST | `/api/actions/:id/reject` | `{payload_hash}` |
| POST | `/api/actions/:id/answer` | `{payload_hash, text}` answers a bot's question; the text becomes the owner's next message |

Pending actions arrive in `actions` on the chat poll and expire after 24 hours.

## Connectors

| Method | Path | Notes |
|---|---|---|
| GET | `/api/connectors` | Returns `{connectors}` from the current workbench. With `?bot={id}` for a shared team Bot, only admins read the catalogue of that Bot's workbench. |
| POST | `/api/connectors/:id/connect` | Where to send the browser: `{url}`, or for GitHub `{github:{state,url}}` (Genmubot's own GitHub App, signed in through the relay). 1Password connects at once and returns `{connector}`. Only from a desktop session (the client's own or one the primary forwards); otherwise 400 |
| POST, DELETE | `/api/connectors/:id/credentials` | Save the fields a connector lists, or disconnect |
| POST | `/api/connectors/:id/verify` | One real read to prove the connection |
| POST | `/api/connectors/:id/install` | Install the CLI a connector runs through, when the entry says `cli_missing` (1Password's `op`). Only on the owner's press; returns the entry |
| GET | `/api/project-updates/repositories` | The short-updates picker returns repository names verified by available GitHub App installations. |
| GET | `/api/project-updates?repos=owner/name,owner/other` | The owner's brief for one to four GitHub repositories. Rechecks the existing repository grant, then reads up to 99 PRs per repository, most recently updated first. Each repository has its own read status. |
| GET | `/api/project-updates/pull?repo=owner/name&number=17` | One PR of a repository the grant covers, for the card a row of the GitHub widget opens: the brief's fields, then `author`, `base`, `head`, `files`, `additions`, `deletions`, `body` and the last ten `comments` (`author`, `at`, `body`; `more_comments` when there are earlier ones), and `avatars`: each of those people's GitHub avatar as base64 by login, fetched by the server from `avatars.githubusercontent.com` only and left out when slow or over 64 KB. A description or comment is cut at 20,000 characters. Read-only |
| GET | `/api/connector-widgets/notion/page?id=` | One Notion page for the card a row of the Notion widget opens; `id` is the page's id or its Notion address, nothing else reaches Notion. `title`, `url`, `content` (Notion Markdown) and `editable`: only a plain page that came back whole. |
| POST | `/api/connector-widgets/notion/page` | `{id, content}` replaces that page's content (never with `allow_deleting_content`; Notion's refusal is the error). `{title, content}` with no `id` makes a private page and answers its `url`. |
| POST | `/api/connector-widgets/notion/page/delete` | `{id}` moves the page to Notion's trash, after the owner confirmed it in the card. |
| GET | `/api/oauth/callback` | Vendor redirects, guarded by a one-time state and the desktop session that started the sign-in; answers a short page saying whether it worked |
| GET | `/api/oauth/github/installed` | Receipt for saved private GitHub App installation redirects; no credentials or data are changed. |

A connector is `{id,name,category,auth,vault,status,account,verified_at,error,help,needs_setup,repositories,fields}`. Secret values are never returned.

## Local chats

| Method | Path | Notes |
|---|---|---|
| GET | `/api/local-chats?provider=&q=&include_automated=` | Lists Codex, Claude and Cursor chats on this machine |
| POST | `/api/local-chats/upgrade/preview` | Body: a list of `{provider,id}`. Suggested name, engine and tier, folders, and secrets as `{id,name,mask}`. Runs no model |
| POST | `/api/local-chats/upgrade` | Body: `{chats,name,avatar_emoji?,provider,access,secrets}`, where `secrets` lists the ids the owner ticked. Creates the bot and starts its first run |

## Computers

| Method | Path | Notes |
|---|---|---|
| GET | `/api/computers` | `{computers:[{id,name,os,installed,online,control,screen?,permissions?}]}` |
| POST | `/api/computers/:id/control` | Owner `{held:true/false}`; returns the computer list. `control` is `bot`, `taking` or `human`; handback is rejected until the helper confirms it stopped |
| GET | `/api/computers/:id/control?job=...` | Windows cancellation checkpoint: `{held,cancel}` |
| POST | `/api/computers/:id/screen` | Owner `{seen?}`; the whole screen now: `{mark,image?}`, a base64 JPEG left out when `seen` is still its `mark`. Only where the list says `screen:true` |
| POST | `/api/computers/:id/input` | Owner's own input, only while `control` is held: `{kind:"click",x,y,right?,count?}`, `{kind:"drag",x,y,to_x,to_y}`, `{kind:"scroll",x,y,dx,dy}`, `{kind:"text",text}` or `{kind:"key",key}`. Positions are fractions of the screen |
| POST | `/api/computers/{id}/permissions` | Asks macOS on that Mac (`mac`, or another of the owner's Macs) to show its permission prompts |
| POST | `/api/computers/poll` | Another of the owner's desktops, down its own tunnel, reports `{id,name,os,pid,held,screen?,permissions?}` and waits up to 25 seconds; reply `{held,job?}`. `screen:true` says it can show the owner its screen and take their input; those jobs come whoever holds control |
| POST | `/api/computers/result` | A helper's answer, up to 32 MiB |

Computer control holds apply to every bot on that computer and survive server restart. `taking` remains until the helper confirms it stopped; a timeout or lost connection is not that confirmation. Handback clears cached window state and does not revive cancelled requests. Windows must report the current `held` state on each poll before receiving more work.

For delegated computer actions, standing app grants must cover the acting bot and every source bot in the task lineage. An approval request with `body.task_only=true` grants only the named bot in that job and its continuations for one hour (`result.expires_at`), ignores `always`, and never changes `computer_grants`. Pending requests are deduplicated within a task.
