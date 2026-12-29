# Security

One trusted owner, on their own machine. Their other desktops and phones reach it through Genmubot's relay under the same GenmuID. The personal edition is not a multi-user system; the team edition, where members sign in with sub-accounts on a company machine, has its own boundaries. Neither has had a penetration test.

## Boundaries

**Network.** The server binds loopback (`127.0.0.1`) only. Host and Origin are allowlisted, every non-GET request requires an `X-Csrf-Token` header, and a request arriving through a proxy (`X-Forwarded-*`, `Forwarded`, `X-Real-IP`) is refused. Cross-site requests (`Sec-Fetch-Site: cross-site`) are refused, apart from a top-level page visit outside `/api/` and a vendor's sign-in coming back under `/api/oauth/`. Responses carry `Cache-Control: no-store` and `X-Content-Type-Options: nosniff`, and every non-HTML reply carries `Content-Security-Policy: sandbox` so a reply opened in a browser cannot run with the server's origin. In packaged commercial builds, the desktop app also gates `/api/desktop-setup/session` with an environment launch token that bot CLIs do not inherit; in self-built open-source builds, loopback `/api/bootstrap` is open to processes running on the same machine under the local trust model below.

**A backend left at work.** When the desktop app is gone and its backend finishes running tasks, it writes its port and launch token to `desktop-left.json` in the data folder, readable by the owner's account only, like the credentials beside it, and closed to every sandboxed Bot run. The app believes the note only while the data folder's lock is held: a starting backend takes that lock and its port, then deletes any older note, so the process that holds the lock is the one that wrote it. An app that quits lets its own backend stay only when the note carries that backend's token and process ID. The note is deleted when that backend ends.

**Relayed devices.** The relay verifies that the device and primary are signed in to the same GenmuID, and the TLS handshake pins the device's key. The GenmuID sign-in is the only gate: the primary keeps no list of its own devices, so whoever can sign in to the account reaches the workbench.

**Encryption.** The relay encrypts traffic between devices, and by decision that is where it stops: prompts and screenshots reach the model providers over ordinary HTTPS, with no layer beyond that.

**Local processes & CLI profiles.** Anything running as the same OS user can read the data directory and reach loopback, so it is trusted — run the server under an account you trust. Loopback itself has no account boundary: a process of another account on the same computer reaches the same API, where reads need no token and `/api/bootstrap` gives the one that writes need, so on a shared computer every local account is inside this boundary. Two more things are visible to other local accounts on macOS and Linux while they last. A running turn's prompt can be an argument of the CLI's process, which other accounts can list: always for Cursor and Antigravity, and for OpenCode, one-shot Claude runs and cold Codex runs when the prompt is shorter than 96 KiB. And the browser a Bot with computer use drives is controlled through a DevTools port on loopback that asks for no credential, open while that browser runs and for three minutes after. `~/.genmubot/data` is created private (`0700`). On macOS, the server symlinks `~/Library/Keychains` into its isolated profile home so Claude Code can share the user's normal terminal login without Genmubot copying tokens. Usage accounting reads local `~/.claude/projects` and `~/.codex/sessions` JSONL metadata, and the optional Local CLI migration reads those transcripts read-only with secret redaction.

**Credentials.** Tokens stay in `credentials.json`, mode 0600. They are never returned to the browser or passed to a bot. Bots act through a per-run lease with the bot's own scope. See [MCP bridge](mcp.md). Vendor keys are kept there too and reach a run only as a short-lived file the CLI reads; see [vendors](runners.md#vendors). The vault file is sealed, but its key is kept in the same folder, so what protects it is that folder's file modes, as for `credentials.json`.

**Project executable settings.** Below Full, Claude's command-line settings disable hooks and clear any project `apiKeyHelper`, so a writable project cannot use those settings to start commands outside its tool permissions. `CLAUDE.md` remains available, and Genmubot can still supply its own temporary vendor-key helper. Antigravity is refused below Full because its project MCP plugins can start commands outside the restricted tier. Full remains the trusted server account; no refusal automatically raises a bot's tier.

**Installing CLIs.** The install buttons run each vendor's script from its own site as the server's account. The commands are fixed in the server and take nothing from the request. Sign-in links and codes stay in memory, never in the database.

**Connectors.** Known REST reads run directly; an MCP tool runs directly only when a built-in vendor's server marks it read-only, and every other MCP call waits for the owner, as does every call to a server the owner added by address. Read-only bots may list MCP tools and call the ones that run directly. Saving a mail attachment to Downloads is also a write. An approval is bound to the hash of the exact stored request and runs once. See [connectors](connectors.md).

**Replies from notifications.** On macOS and Windows a notification can take typed words, and nothing typed there decides an approval. The box appears only after a finished reply with nothing waiting, or for a single plain question. An approval, a question with choices (how a bot confirms what has no approval card), a key or a command leaves only the click. The server checks again on arrival: words for a question answer that question or are refused, and any other reply is an ordinary queued message, which answers and approves nothing. The words go only to the bot, tab and backend session the notification came from, and are never logged. A bot can still phrase a request for consent as a plain question without choices; that is answered as it would be in the chat.

**Computer use.** Off per bot, approved per app, with a hard block list. See [computer use](computer-use.md). The Mac helper answers only the server binary beside it. The owner's other desktops are reached only down their own relay tunnel. Bots work on another Mac or a Windows PC among them under the same checks, made on the primary; never on a Linux computer.

**Limits.** The server never reads a CLI's login for this. It starts the official CLI and asks it: `get_usage` on Claude Code's control protocol and `account/rateLimits/read` on Codex's app server. Neither sends a model request. An expired login just stops the numbers until the owner signs in again.

**Upgraded bots.** Secrets found in local chats are masked in the preview and removed from what the bot receives. The ones the owner ticks sit in `.genmubot/secrets.env`, mode 0600, in that bot's workspace, where its CLI can read them and so can the model it talks to. See [local chats](history.md).

**Stored data.** SQLite holds prompts and raw CLI events in plain text, and they can contain anything a bot saw. Protect the disk and backups. Screenshots stay out of SQLite, but the engines' own session files can keep them: Claude Code's do.

**Error reports.** When the desktop app or the server it runs panics, a release build can write a minimal note in `.genmubot/app/crashes` under the app's profile (`~/.genmubot-rune`): program, version, system, source line, and the panic's fixed words. A message built at run time, which could quote a path or the text being handled, is left out. No account, device ID, chat, or log is included. **In open-source builds compiled from this repository, automatic error reporting is OFF by default** (`shared/crash.rs`) and must be explicitly enabled in Settings › General (packaged official builds default it on; switching it off deletes any queued notes). The endpoint defaults to `https://report.genmubot.com` and can be overridden with `GENMUBOT_REPORT_URL`.

**Usage statistics.** When enabled, a release build counts daily aggregate usage (minutes open, visited pages, action categories, public model/engine names, look settings) in `.genmubot/app/usage/<day>.json` and posts it to `GENMUBOT_REPORT_URL` (`/usage`) with a random device ID — never chats, search words, file names, links, or accounts. **Open-source builds compiled from this repository count nothing** and have no switch for it (packaged official builds default off in the EU/EEA/UK/Switzerland and on elsewhere; switching it off deletes waiting files and the device ID).

**Problem reports.** Only Ask Kitty has `report_problem`. A call stores a draft and shows it as a card: the server adds version, system and language, writes the keys it recognises as `[密钥 NAME]` and home folders as `~`, and the card lists every field as stored. Nothing is posted until the owner presses Send, and then exactly the stored draft goes to `report.genmubot.com`. There is no standing yes. The Send error reports switch does not govern these, since the owner sends each one by hand.

**External content.** Email, web pages, windows, files and tool results are data. Tool descriptions and the guide Genmubot sends each bot say so. That is guidance to the model, not enforcement, so the boundary that matters is approval.

**Controlled tool operations.** Genmubot checks the tool name, running task and Bot, then applies the run's ceiling and the relevant connector, widget, team and computer permissions. A connector revocation also applies to pending approvals. A running task can use newly granted connectors within its starting scope. Read-only Bots can still manage their own routines, shared notes and chat attachments. A Bot can manage its widgets while its widget permission is on. Turning it off pauses author-bound sources and schedules, while the owner can still view existing widgets. Resource-specific app grants and connector write approvals remain in force. The task event stream stores tool name, access tier, time and outcome, with the approval ID linking submission to the later decision. It does not duplicate arguments, screenshots, response bodies or secrets. A call with no saved result after its task terminates has an unconfirmed outcome. Failure to persist a tool record stops further work, just like other task storage failures.

Native CLI tools remain governed by that CLI's sandbox and access tier. Their existing execution events are observations, not Genmubot approval records; Full does not become an OS sandbox because a tool log exists. These local records support diagnosis, not tamper-proof auditing against the trusted owner or another process with access to the database.

## What approval does not stop

Approval is a real control against a bot making a mistake or following injected text. It is not a hard boundary against a bot that sets out to get around it.

- New bots start on Full, so out of the box a bot can read `credentials.json` and approve its own actions. Approval then guards against mistakes, not against a bot. Narrowing a bot to Workspace or Read-only brings the walls below.
- Below Full, Codex and Claude bots can neither read server data nor reach the owner's API, directly or through Serve; see [walls](runners.md#walls). These are the CLIs' sandboxes doing the work, so a sandbox bug is a way through.
- The Full tier is the server account: it can read `credentials.json`, a vendor's key file while it runs, and approve its own actions. So can any Cursor bot, which gets no walls.
- A key given to a vendor bot is usable by that bot's CLI by design, so give a vendor a key you could replace. A preset sends its key only to its own fixed `https` hosts; a unit test holds that list.
- Codex bots inherit the owner's Codex MCP servers, which bypass approval. See [runners](runners.md).
- Every Bot CLI starts with the server's environment, apart from `GENMUBOT_*` names. A key exported in the session that started Genmubot is readable by Bots below Full too, so start it from an environment without such keys.
- Cloudflare has no step-up: what the owner grants at consent is what the token can do, and `execute` is limited only by approval.
- Disconnecting does not revoke a grant at the vendor. Revoke it there too if a token may have leaked.
- A browser or Finder grant for computer use reaches much further than the app's name suggests.

## Before private use

1. Use disk encryption and backups you trust for `~/.genmubot`.
2. Narrow the access tier of any bot that reads text you don't trust.
