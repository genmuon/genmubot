# Runners

A run is one process of the official CLI, started in the bot's project directory, in its own process group. Binaries come from the server's PATH, plus `~/.local/bin` and `~/.opencode/bin`: `codex`, `claude`, `agent`, `agy`, `opencode`. Codex runs as `codex app-server`, driven by `genmubot codex-bridge` so replies stream. macOS and Linux support the access tiers below; native Windows supports the owner’s explicitly confirmed Full-access Codex, Claude Code, Grok Build, Antigravity and OpenCode bots.

Settings installs each CLI and starts its sign-in, or do both yourself. Genmubot runs the CLIs unmodified on their normal login and never reads, copies or forwards it. On macOS and Linux a CLI belongs to the computer: sign-in, `auth status`, discovery, installs, upgrades and the owner's own runs start it with `HOME` set to the operating-system account's home and no `CLAUDE_CONFIG_DIR` or `CODEX_HOME` unless the owner set a non-default one (`Profile::cli_home`, `providers::computer_cli_environment`). Every Genmubot account on the computer, the terminal and other apps share that one install and sign-in; Claude Code keeps a named config folder's sign-in in a Keychain item of its own even when it spells the default, which is why the default is never named. The owner's own Bots run Claude Code without `--setting-sources project` and `--strict-mcp-config`, so their settings, plugins and MCP servers apply as in the terminal (`runner::owners_own`); market, review, team and API-vendor runs keep them. Several Claude Code processes refreshing one sign-in can rotate the token out from under each other; that is the terminal's behaviour too. Windows uses the operating-system account for native CLIs and keeps existing app-only login folders as a fallback. A team's sandbox keeps its own home, and a model-vendor run its own profile. Codex handles its own credentials. Genmubot records terminal Codex errors and skips reconnect notifications marked with `willRetry`. `GENMUBOT_*` variables are removed from the child's environment. On Unix the prompt is one literal argument after `--`, with no shell. Windows bridges pass prompts through an owned stdin pipe after entering the task’s Job Object.

## Installing and signing in

Signing out affects every bot and terminal that shares the login on the selected computer. After Claude Code signs out, Genmubot checks the CLI's current status before reporting the result. If the check is inconclusive, refresh the provider page to check again.

Installing, upgrading or removing Genmubot leaves the computer’s CLI programs and logins alone. This includes the Windows uninstaller’s option to clear app data. Opening settings, changing accounts, switching nodes and version checks only discover existing installations. A failed probe never triggers a repair or removal.

The selected computer resolves the active executable itself. Settings can explicitly install, upgrade or uninstall a CLI there. Uninstall keeps the login. To sign out as well, sign out before uninstalling. When several installations already exist, the next program on PATH may appear after removal. Genmubot reports that other copy and leaves it in place. Known npm, Homebrew and WinGet packages use the matching manager and package identifier. If the source cannot be identified safely, the detail page explains why removal is unavailable. The selected OS account still needs permission to manage that installation.

The buttons run fixed commands, and nothing from the request reaches them:

| | Install | Sign in |
|---|---|---|
| Claude | `curl -fsSL https://claude.ai/install.sh \| bash` | `claude auth login`: a link, then a code pasted back |
| Codex | `curl -fsSL https://chatgpt.com/codex/install.sh \| sh` | `codex login --device-auth`: a link and a code to type there |
| Grok Build (formerly Cursor) | `curl -fsS https://cursor.com/install \| bash` | `agent login`: a link |
| Antigravity | `curl -fsSL https://antigravity.google/cli/install.sh \| bash` | [`agy acp --login`](https://antigravity.google/docs/ide/extensions/acp/#flags) (CLI 1.5.0 or newer): a link, then a code pasted back. The job waits for the login command to exit successfully. `agy models` checks model availability separately |
| OpenCode | `curl -fsSL https://opencode.ai/install \| bash` | none: its free `opencode/*` models need no account |

Claude, Codex and Cursor install under the home folder without sudo and link into `~/.local/bin`, which has to be on the server's PATH. An install that finishes without a binary on PATH says so instead of pretending. An install is limited to 10 minutes and a sign-in to 15, and Cancel kills the process group. A signed-out CLI gets the same sign-in without the install. Windows Codex opens a browser for sign-ins started on that computer. Sign-ins started from another computer use the device code.

First setup reuses an installed CLI that confirms its sign-in. If several qualify, the main Bot’s CLI takes priority. A desktop on macOS or Linux resolves the login shell’s PATH before it probes, checks for updates or runs the first task. A Bot arriving on an execution node uses that computer’s installation and normal CLI login. Switching devices does not install software or transfer credentials. When no signed-in CLI is available, choose Use free models to set up OpenCode or Use my AI subscription to install or sign in to a CLI. Setup checks again before downloading in case the initial list is stale. A Genmubot install of OpenCode makes its preferred model a free one whose provider keeps no data (DeepSeek or GLM Flash Free); Big Pickle and some other free models may train on what they are sent.

The workspace checks each installed CLI’s `--version` against its official latest release, at most once every 6 hours: npm metadata for Claude and Codex, GitHub release metadata for OpenCode. When one is behind, an upgrade button sits beside usage; only clicking it starts an update (`POST /api/cli-updates`). Genmubot never updates CLIs on a timer. An explicit npm update targets the selected prefix and advertised version. Homebrew and WinGet update the selected package through their own channels. Supported standalone CLIs use their vendor updater. Windows installations made through Settings use the installers described below. A queued/running turn or remaining process cleanup refuses the upgrade; a setup/login already in progress refuses the entire batch. New turns cannot launch that CLI while its upgrade reservation is active. A zero installer exit code alone is insufficient: Genmubot reads the executable’s version again and requires at least the selected latest version before marking the job done. Cursor is left out: it has no npm package to compare. Antigravity updates itself.

The link shows in settings and as a card in the main bot's chat. The chat stores only that a sign-in is waiting: links and codes stay in the server's memory and go with the job, so a card from a finished sign-in says that it ended. Unix setup suppresses opening a browser on the server. The official native Windows Claude login may open the local browser; its URL and code entry also remain in settings.

## Native Windows CLI setup

The desktop checks the account’s PATH, including the usual local installation directories, before its managed copies. Native executables and supported native packages behind npm shims work without invoking shell scripts. Sign-in, model discovery and task bridges use the same search order. The app keeps its own data directory separate. An existing terminal installation takes precedence over an extra managed binary. A supported external installation can be removed from Settings after confirmation.

Claude Code is the unmodified, bundled-runtime Windows x64 executable from the official `@anthropic-ai/claude-code-win32-x64` npm package, installed under `%LOCALAPPDATA%\Programs\Genmubot\Claude`. npm metadata supplies the current version, package URL and SHA512 integrity; Node is not installed or required. OpenCode uses the official latest GitHub release’s baseline x64 asset and SHA256 digest, rather than reinstalling a fixed older version. Both installers inspect the archive’s one fixed executable member, refuse links or duplicates, verify the candidate’s `--version`, then atomically replace the installed executable. A locked executable fails with the previous version retained. The parent owns and removes staging files after completion or cancellation. Codex uses the official `@openai/codex` native Windows optional package selected by its published npm alias. Its complete `vendor/x86_64-pc-windows-msvc` layout is retained: manifest, CLI, code-mode host, bundled ripgrep and resource binaries. Installation validates the actual published npm manifest, required regular members, CLI version and a real bundled-ripgrep search before activating the versioned directory. One same-directory atomic `active-version` file selects the complete bundle; a failed or interrupted switch leaves the previously selected bundle available. Existing same-version bundles are verified rather than overwritten. Old inactive versions are removed after activation when Windows permits it. Node and the old PowerShell installer path are not required.

Grok Build (Cursor's `agent`) and Antigravity (`agy`) follow their vendors' own Windows installers without running them. For Grok Build Genmubot reads the release named in [`https://cursor.com/install?win32=true`](https://cursor.com/install?win32=true) (`irm 'https://cursor.com/install?win32=true' | iex`), downloads that release's x64 `agent-cli-package.zip` from `downloads.cursor.com` and checks it against the SHA256 Cursor publishes beside it, refuses links or paths outside `dist-package`, checks the package's `--version`, and activates it under `%LOCALAPPDATA%\Programs\Genmubot\Cursor\versions` with the same `active-version` file as Codex. It runs the package's own `node.exe index.js`, never the `.cmd`/PowerShell launchers, so a prompt is not re-parsed by cmd.exe. For Antigravity Genmubot reads the `windows_amd64` manifest Google's [`install.ps1`](https://antigravity.google/cli/install.ps1) uses (`irm https://antigravity.google/cli/install.ps1 | iex`, documented in [Getting started](https://antigravity.google/docs/getting-started)), accepts only a download from Google's `antigravity-public` bucket, checks its SHA512 and `--version`, and replaces `%LOCALAPPDATA%\Programs\Genmubot\Antigravity\agy.exe`. Both sign in with their own commands (`agent login`, `agy acp --login`) and run with `HOME`/`USERPROFILE` set to the operating-system user’s home. Known limit: on Windows neither yet loads Genmubot's tools; the chat shows a notice for each such turn.

The existing ten-minute install limit covers metadata download, extraction and verification inside the Windows Job Object; closing the job stops its descendants. Login keeps the same controlled stdin pipe open, so a pasted Claude authorization code reaches the official `claude auth login` process. Authentication is checked through the documented JSON-default `claude auth status`. Normal Claude runs, discovery and login reuse the account’s default Claude profile or an explicitly configured directory. A legacy Genmubot-only profile remains usable when the account has no standard profile directory. Inherited Anthropic API keys, OAuth tokens and alternative cloud-provider credentials are removed. The managed Windows Claude sets the official `CLAUDE_CODE_MAX_RETRIES=0` so a rejected credential or network failure returns to the chat instead of entering the CLI’s long default retry wait; the owner can retry explicitly. Git Bash is optional with current native Claude releases; PowerShell is supported without installing Git or WSL. [Official Windows setup](https://code.claude.com/docs/en/setup), [CLI authentication and update commands](https://code.claude.com/docs/en/cli-reference).

Windows Claude and Codex API vendors remain limited to the owner’s explicitly confirmed Full-access bots. A Claude vendor receives a separate `data/vendor-claude/<vendor-id>` profile and its own Anthropic profile subdirectory, its selected `ANTHROPIC_BASE_URL` and key only in that run’s child environment. No lease key file or secret command-line argument is written, and no personal OAuth login or alternate provider can override that credential. The commands Claude starts do inherit the key: its one switch for that, `CLAUDE_CODE_SUBPROCESS_ENV_SCRUB`, would also take the owner's other credentials (cloud keys, package tokens) away from those commands. Full-access tools run under the owner’s OS account and must be trusted with the selected vendor key. Review and market bots retain their existing Windows rejection. [Claude credential configuration](https://code.claude.com/docs/en/authentication).

## Model, strength and speed

The composer lists each model with its source. The preferred CLI model appears once. Select a different model directly in the conversation. When the Bot moves, it uses the same CLI on the destination computer with that computer’s preferred model or the CLI default. Changing the preference clears previous CLI selections for that provider on that computer. API vendor choices and one-message model mentions remain separate. This device remembers recent selections by workbench, Bot, conversation scope and execution node. A saved choice requires a matching visible entry in the live catalogue, including its provider and vendor. Changing a shared team Bot requires confirmation.

Effort is a per-model override. The slider appears for two or more levels. Each tick represents one supported level. The value beside the heading follows the drag, and releasing writes one change. Model changes restore only supported levels from the same model and source. The runner also drops unsupported effort and speed values at launch (`providers::fit_choice`). When a preset API does not enumerate levels, `providers/vendors.rs` supplies model-specific fallbacks. Explicit capability lists, including empty lists, and owner restrictions take precedence.

Claude Code receives `--model`, `--effort` and `fastMode` in settings. Codex receives `-c model=`, `-c model_reasoning_effort=` and `-c service_tier=`. Cursor uses `--model` only. Antigravity lists effort variants as suffixed IDs. The client groups them and the runner sends separate `--model` and `--effort` arguments. Fast is offered for a Codex-engine vendor (sent as `service_tier`) and for Anthropic's own key; Claude Code checks fast mode with Anthropic directly, so the switch is not shown for any other Claude-engine vendor.

## Vendors

A vendor identifies a model source. The Bot records its ID. The execution host resolves that ID, the model and its settings against its own available sources. It chooses one runner per attempt, shared by cold and warm launches. The primary and any authorized backups use the same lookup. A backup key is resolved only on failover. Stopping a task or removing a backup prevents that handover.

A preset needs only the key. A custom vendor needs a name, an interface and an address. The key is stored with the connector credentials. For CLI runs on Unix, Genmubot writes it to a 0600 file beside the lease and removes it afterwards. The CLI reads it through a command, keeping it out of arguments and inherited environment variables. An `op://` reference works as a key.

Windows supports Responses vendors through Codex on the owner's explicitly confirmed Full-access bots. The runner sets a separate `CODEX_HOME` under `data/vendor-codex/<vendor-id>`, removes inherited account-authentication variables and supplies the selected key only to that run's child environment through Codex's supported `env_key` setting. No temporary key file is written. The commands Codex starts do not inherit it (`shell_environment_policy.exclude`; checked with codex-cli 0.174.0 on macOS, not on Windows). The provider sets `requires_openai_auth=false`, so it uses that key independently of the owner's ChatGPT login. Same-vendor conversations keep their Codex session state in that separate home. Full-access tools share the server's OS privileges and must be trusted with the configured vendor. Review and market bots retain their existing launch restrictions and Windows process termination stays inside the existing Job Object. [Codex configuration](https://developers.openai.com/codex/config-reference), [Codex environment variables](https://developers.openai.com/codex/environment-variables).

- **Claude on Unix** gets `apiKeyHelper` and `ANTHROPIC_BASE_URL`, and a config directory of its own, `vendor-claude/<vendor-id>` in the data directory (`.vendor-claude/<vendor-id>` in the person's CLI home on a team, whose sandboxed runs don't see the data directory and get a new `/tmp` each time). One per vendor, as on Windows: Usage tells whose key paid by the folder a transcript is in, on any computer and for side calls such as reactions. That directory is what protects the owner: while signed in, Claude sends the owner's own token to the given address, helper or not. Inherited `ANTHROPIC_API_KEY` and `ANTHROPIC_AUTH_TOKEN` are removed. The cost is that local chats do not see these runs.
- **Codex on Unix** gets a `model_providers.genmu_<id>` override with `requires_openai_auth=false` and `auth.command`; Windows uses the isolated `env_key` path described above.

**Presets** in `server/src/providers/vendors.rs` own their regional addresses. The vendor ID is the preset ID. Saving a key checks the provider's model list. Claude-compatible relays can expose a public list, so the region check also sends an empty Messages request to verify the key without generating a reply. Discovery and generation use the same API prefix and authentication scheme. A supplied `/v1` or full endpoint is normalized once. The owner can add a model ID manually if the list is unavailable.

Explicit Chat Completions URLs ending in `/chat/completions` and Messages URLs ending in `/v1/messages` or the Anthropic API prefix `/v1` select the built-in HTTP runner even when a CLI is installed. This preserves the chosen protocol and sends a single API key header. For a Claude gateway that accepts only `x-api-key`, use its Messages URL. The unversioned Claude gateway root keeps the CLI path when installed. Its [official key helper](https://code.claude.com/docs/en/llm-gateway-connect) sends both credential headers. An explicit `/responses` endpoint uses Codex when available. Without Codex it uses the built-in Responses runner at that same endpoint. Discovery and generation share the API prefix. A subscription continues to use its CLI.

**Gemini** runs through the selected Google AI Studio or Vertex AI source. AI Studio uses [ListModels](https://ai.google.dev/api/models#method:-models.list) and keeps Gemini models that support `generateContent`. A personal Bot from an older version may have lost its source. A local turn restores it only when there is exactly one configured Gemini source with a usable key and model. If the choice is ambiguous, select the source in the model picker. Removing a key stops requests until that source is configured again.

Google can list a retiring model after a project loses access. Saving or refreshing AI Studio checks the affected models in parallel with `countTokens` and a fixed sample. It sends no chat history. A timeout or rate limit leaves the listing intact. A confirmed rejection removes the model for this project. Affected Bots and tabs use the same source's preference or its first available model. Manually added models and other computers keep their own settings.

If an older installation still selects an affected model, the first turn checks the saved catalogue before generation. A desktop checks its own copy and keeps its sync relationship. An unrelated model or vendor skips this check.

The machine running the task resolves an unset API model from that source's preference and catalogue. A 429, 500, 502, 503, 504 or 529 response, or a connection that could not be opened, before streaming can retry the current model request twice with backoff. A longer provider delay than 30 seconds or a recognized spending or daily limit ends retries, and a request that timed out on this side is not retried. An overload or server error reported in the middle of a Messages, Chat Completions or Responses stream replays the request once without streaming it again, as a dropped stream does on every built-in runner. If the replay breaks too, the error counts as an upstream outage, so a configured backup can take over. A retry never repeats an earlier tool call.

A non-Anthropic vendor rejects Claude's own model names, so a Claude run on one sets `ANTHROPIC_DEFAULT_OPUS_MODEL`, `_SONNET_MODEL`, `_HAIKU_MODEL` and `CLAUDE_CODE_SUBAGENT_MODEL` to the bot's model, and side jobs and subagents stay on it.

`CLAUDE_CODE_SUBPROCESS_ENV_SCRUB` is not used: it forces the default permission mode and bots lose Bash. Addresses are `https`, or `http` for this machine only. Codex's workspace tier cannot reach a local address, because its proxy refuses them. Moving a bot on or off a vendor starts a new session with recent turns handed over.

## Access tiers

New bots start on Full. Bots upgraded from local chats take the widest tier those chats ran with; see [local chats](history.md).

| | Read-only | Workspace | Full |
|---|---|---|---|
| Codex | `genmubot` permission profile: reads only | Same profile: writes to the project, `/tmp` and the temp folder, network through Codex's managed proxy | `--dangerously-bypass-approvals-and-sandbox` |
| Claude | `--tools Read,Glob,Grep --permission-mode dontAsk`, read denies | `--permission-mode acceptEdits`, sandbox on, network open except the owner's API, read and edit denies, `--permission-prompt-tool` for eligible in-sandbox approvals | `--dangerously-skip-permissions` |
| Cursor | `--mode ask --sandbox enabled` | `--force --sandbox enabled` | `--force --sandbox disabled` |
| Antigravity | `--dangerously-skip-permissions` inside Seatbelt: writes only to its own `~/.gemini/antigravity-cli`, `~/Library/Caches` and the temp folders. Refused in a team sandbox | Same, plus the project. In a team sandbox, the sandbox is the wall | `--dangerously-skip-permissions` |
| OpenCode | edits and shell denied | edits and shell allowed, folders outside the project denied | everything allowed |

Always on:

- Codex: the runner writes `exec --json --skip-git-repo-check` for the bridge, which drops both and passes the `-c` options to `codex app-server`; Local native-only sandboxes use `approval_policy="never"`.
- Claude: `-p --output-format stream-json --verbose --include-partial-messages --strict-mcp-config`, without `--setting-sources project` and `--strict-mcp-config` in the owner's own Bots' runs. Local runs below Full (Workspace, and Read-only inside Seatbelt or Bubblewrap) use an empty `--setting-sources` to keep project startup settings out of the sandbox's parent process, so they load no `CLAUDE.md`; the persona reaches them on the session note (below). Ordinary Full runs and team containers retain their existing settings sources. `--bare` is avoided because it stops the CLI reading its login. Ordinary interactive runs with a tool lease use `--input-format stream-json --replay-user-messages` and acknowledge additional user messages by UUID.
- Cursor: `-p --output-format stream-json --stream-partial-output --trust --approve-mcps`. A run gets its own temporary MCP plugin via `--plugin-dir`.
- Antigravity: `--output-format stream-json --prompt=<prompt>`, resumed with `--conversation <id>`. `agy models` lists each model once per effort (`gemini-4-neon-high`); they show as one model with its efforts and run as `--model gemini-4-neon --effort high`. The MCP bridge uses the existing workspace plugin only in the Bot’s registered Genmubot workspace. Tasks in that workspace and its subdirectories wait for the active run to finish.
- OpenCode: `run --format json --auto`, with permissions and Genmubot's MCP server in `OPENCODE_CONFIG_CONTENT`. Restricted local runs also inherit the vault boundary below.
  Its JSON output reports a text part only once the part is finished, so OpenCode Bots show each part at once instead of typing it. Live text would need OpenCode's server event stream.

The Codex app server accepts `turn/steer` for the expected turn ID. Both native API bridges accept follow-ups after saved tool results, before another model call. An internal request on the existing task lease carries this input separately from the tools visible to the model. A declined addition returns to the regular queue. A lost confirmation leaves the workbench message on hold until delivery is resolved.

Antigravity and OpenCode events are retold as Claude's stream-json, so the chat, history and resume read them unchanged. Neither runs a bot bought from the market: they have no wall for the data directory.

These tiers are the CLI's own limits, not an OS boundary. Full can do anything the server's account can.

Below Full, Claude's command-line settings disable hooks and clear the project's `apiKeyHelper`. A configured model vendor replaces that cleared helper with Genmubot's own command to read the temporary vendor key. Full keeps the owner's existing project-setting behavior.

Not every run reads the Bot's `AGENTS.md`: the HTTP runners never do, Claude with an empty `--setting-sources` doesn't, and neither does Codex with `project_doc_max_bytes=0` (traded Bots, team tasks on a personal Mac). So `memory::note` gives every engine the persona inside the guide, cut at 8 KiB, at the start of a session and again whenever the file changes. Engines that read the file themselves see it twice, once a session. The cat gets a shorter guide without the tools and Bot collaboration it has no use for.

Antigravity's own limits don't hold a Bot in (agy 1.5.25): with `--sandbox` or `--mode auto` its file tool still writes outside the folder, and project MCP plugins start commands even in plan mode. Below Full it therefore runs unprompted inside a wall from outside, which also covers those plugins. On a Mac that is Seatbelt (`runner/local_vault.rs`). Elsewhere on this computer it is refused below Full. On a team server the sandbox is the wall for Workspace; Read-only is refused there, because the sandbox leaves the folder writable. Genmubot never raises the tier automatically.

## Permission cards

An eligible step beyond Workspace can ask for approval (`approvals::permission`). Claude calls `--permission-prompt-tool mcp__genmubot__permission_prompt` through the run's tool lease. Each request becomes a card in the conversation (`connector_actions`, connector `permission`) and the run waits for an answer: Allow once, Allow for this conversation, Always allow or Deny. Nobody answering in 6 hours (`permission::WAIT`, half the 12-hour run limit) refuses the step, marks the card expired and tells the Bot so. Claude gets the same wait as its per-server MCP `timeout` (otherwise it drops a quiet tool call after 30 minutes), and a run's tool lease lasts as long as the run may. A kept yes is a `connector_grants` row for a rule: one command (`Bash(cargo build)`), the files of one folder (`Write(/path)`), one site or one tool; Allow for this conversation is scoped to the tab (`permission@<tab>`) and stays out of the Bot's settings, Always allow shows there under Allowed tools and can be taken back. As with Always allow on connector tools, only a Bot's own run keeps one, and in a team only an admin.

Claude Workspace can ask to edit outside the Bot's folder when the path is outside the protected data. Local commands protected only by the CLI sandbox stay inside it. A Codex task with a separate Bubblewrap boundary can still ask for approval because the outer boundary also applies to approved commands. Read-only, reviews, market Bots and consultations keep their existing card restrictions. Team commands stay inside the team sandbox.

A Bot whose Approvals is Never ask skips these cards too and the step goes ahead (`approvals::never_asks`), judged by the Bot the job started from, as for its writes; a PR follow-up and other forced-review cases still ask.

When the engine still refuses a tool, the chat's warning names each tool and the start of what it was to do, from Claude's `permission_denials`.

## Walls

Bots run as the owner's account, and the server cannot tell them from the owner: a local process can forge every header, and the API treats a request from this machine as the owner. So the walls live in each CLI's sandbox, and each run below Full gets:

- **No reads** of the data directory or the other bots' workspaces. Its own workspace stays open. The list is built at launch, and `credentials.json` is on it before it exists.
- **No route to the owner's API**, on any address. Codex's managed proxy refuses loopback and private addresses. Claude gets `sandbox.network.deniedDomains` and `WebFetch` denies for every allowed origin and the addresses it resolves to. A failed lookup leaves those addresses off; the names are still denied.

Costs of the wall on Codex's workspace tier: no reaching localhost or the LAN, and no direct connections, so `git` over SSH fails while HTTPS works. MCP servers run outside the sandbox, so `genmubot mcp-proxy` still reads its lease.

The local vault boundary covers all restricted turns, including turns with no keys. It hides other turns' staged files and exposes only the current turn's files as read-only. Full turns and team containers use their existing launch paths.

- **Codex** needs CLI 0.173.0 or later for local restricted turns. The bridge verifies the effective named profile on start and resume. On macOS it uses the native profile alone. On Linux the native deny hides the whole staging directory. Turns with keys also use Bubblewrap to mount a private read-only view of their own files while keeping the native profile in force.
- **Claude** Workspace needs Code 2.1.285 or later and a working native Bash sandbox. The current turn's staged files are readable through sandboxed Bash. Read-only keeps its usual file tools and inherits the host vault boundary.
- **OpenCode** keeps its CLI tool permissions and inherits the host vault boundary. The inherited launcher is macOS Seatbelt or Linux Bubblewrap (`/usr/bin/bwrap` with working user namespaces).
- **Cursor** restricted local turns stop until its filesystem boundary can be verified. Full can still launch it.

A bot from the market has more on top: see [market.md](market.md). Its run closes every entry of the owner's home folder apart from the one holding its own folder, and with the network off Claude gets no `WebFetch` allow and Codex explicitly disables command networking and web search.

## MCP configuration

Claude bots get none of the owner's MCP servers. Codex bots read `~/.codex/config.toml`, minus hooks, apps, plugins and `notify`, which every run turns off with `-c features.hooks=false -c features.apps=false -c features.plugins=false -c notify=[]`.

In a personal workbench, MCP servers in that file stay on and use the owner's Codex
grants. Team turns use the Genmubot MCP proxy on both the server and a work computer.
Before starting or resuming a team turn, the Codex bridge reads the effective MCP
configuration and disables every inherited server other than the supplied proxy.
It checks the new or resumed thread's active MCP inventory before sending the turn.
If Codex cannot verify that inventory, the team turn stops with an explanation.
Claude uses its strict MCP configuration. A team's Bots, and personal Bots on a team's server, run on any CLI the machine runs, as personal Bots do; Cursor and Antigravity reach the Genmubot MCP through their own config files (`cursor_mcp_plugin`, `antigravity_mcp_config`), made group-readable in a team sandbox, which runs as the member's UID in the service's group. The exception is OpenCode: a team sandbox runs it only on the company's OpenCode models (`OPENCODE_CONSOLE`), and never on a work computer. The listing marks it `bots_unavailable` (`TEAM_OPENCODE_COMPANY_ONLY`, or `TEAM_OPENCODE_NODE_UNAVAILABLE` on a node), a Bot's model menu shows it greyed out with that reason on hover, it is not a team main Bot's default, and `providers::validate_for`, the work computer and the runner refuse other OpenCode choices. The provider page installs, signs in and updates every CLI the machine can run, in a team too. On a Mac that is both its owner's personal primary and a team node, the node's tab manages the machine owner's own CLIs (their real login profile, `providers::cli_in` with the machine profile): its owner installs, signs in (same link/code flows), checks and runs upgrades and cancels there; status is `providers::machine_status`, which counts only subscription sign-ins for Codex and Claude Code. Other admins get `INSTALL_NODE_OWNER`.
A work computer must support managed MCP before it can accept a new team turn.
Finish turns launched by the old runner before upgrading so the policy applies to
every active turn.

## Resume and handover

A session ID comes only from the run's own output and must look like one. The next message resumes it: Codex through the app server's `thread/resume` (the runner still writes `exec resume ID` with Codex options before it, and the bridge translates), `claude --resume ID`, `agent --resume ID`, `agy --conversation ID`, `opencode run --session ID`. If there is nothing to resume, recent turns are handed over as background; see [bots](bot-workbench.md).

An API checkpoint belongs to the built-in runner. A CLI session belongs to the CLI. When switching between them, or if a local API checkpoint is missing, the executing host starts with the visible conversation history. The normal resume path only needs a session ID and the source of that session.

The built-in OpenAI, Anthropic and Gemini runners save each complete tool batch in the existing session file before reporting its results. The next turn may use that checkpoint when the engine, vendor, execution scope and history still match. Runs with unsaved batches, ephemeral credentials or unsupported attachments can fall back to the visible handover. A handover can carry the latest reported checklist and up to 12 recent action IDs and statuses. Treat a checklist as a hint and verify effects before continuing.

On an explicit retry, the connector ledger also checks earlier attempts by the same author in that conversation. Matching completed, pending or uncertain actions return their existing acknowledgements. This never grants new approval. A fresh request is independent. Arbitrary shell commands and external effects that happened before a receipt was recorded can still need manual verification.

The direct runners ask for a revised approach after three identical observations of a single round or a two-round cycle. They stop on the fifth with `error_no_progress`. A changed result breaks the repetition. Successful mutations and explicit waits are excluded. The external CLIs control their own tool loops.

## Checking task outcomes

If a CLI cannot authenticate during a turn, open the provider settings from that turn to check the computer that ran it. A local account or model list can still appear after a rejected request. Genmubot keeps that login unconfirmed until a new authorization completes or the CLI successfully runs a turn. It leaves other computers and API vendors unchanged.

Expand a tool in developer mode to see its duration and the associated model request, when available. The existing `GET /api/bots/{id}/turns/{task}/steps` response includes `plan`, `steps` and `model_calls`. A step's `model_call_id` refers to one request, even when it launched multiple tools. Sum estimates over requests once. Retries count additional transport attempts within that request. The usage report remains authoritative for recorded totals. Older events and external CLIs may lack timing, pricing or usage.

The Context page totals the conversation, outside developer mode too, as the usage report counts saved runs. Total tokens is every token they reported: input, cache reads and writes, and output. Paid via API is what runs paid by the call cost, from the same price list and at the same speed a team member's report uses. A run is paid by the call when the built-in bridge ran it, or Claude Code, Codex, OpenCode or Gemini ran it on a vendor's key; a subscription's runs add tokens only. Paid tokens with no known price show as unpriced, never as free. Compactions, deleted and resent turns, and the background runs the conversation started all count. A fork starts its own total, and the turn count still restarts at each compaction. Claude reports its subagents' tokens apart from the turn, so such a turn counts less here than in the usage report, which reads them from transcripts.

Run the real engine and workspace tools against repeatable local model responses and a simulated delivery service. No model account is required.

```sh
cargo build --locked --manifest-path server/Cargo.toml --bin genmubot
python3 scripts/eval-runtime.py target/debug/genmubot --require-trace --runs 3 --output results.json
python3 scripts/test-eval-runtime.py
# Run on a Unix test host without Codex or Claude Code installed.
python3 scripts/test-provider-routing.py target/debug/genmubot
```

The routing test starts a temporary server and exercises failover, cancellation, lost checkpoints and an HTTP to CLI round trip. The runtime evaluation covers Chat Completions, Responses, Messages and Gemini. The report separates control cases from task completion and recovery rates. It includes wall-clock time, error counts, retries and usage. Loopback token counts come from fixed test responses and have no billable cost. CI runs one pass of every protocol. Use the same script, machine and build profile to compare revisions.

For real tasks, save one JSON object per line next to the artifacts. Supply a trusted expected SHA-256 for every required file, the final task status, elapsed milliseconds and a copy of the step trace. Set `recovery` for a task that included a fault. The example expects an empty file named `done.txt`.

```json
{"status":"completed","latency_ms":530,"recovery":true,"expected_sha256":{"done.txt":"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"},"trace":{"steps":[{"status":"done"}],"model_calls":[{"retries":1,"usage":{"tokens":42,"cost":0.001}}]}}
```

Run `python3 scripts/eval-runtime.py --records tasks.jsonl --output results.json`. The grader runs offline and returns a nonzero exit code on a mismatch. The output excludes artifact contents, prompts and raw traces. Missing prices or incomplete usage leave the corresponding total unknown. Keep the input records private.

## Ending a run

A task succeeds only with exit code zero, a successful terminal event and persisted output. Output batches are transactional; a failed batch stops the provider and fails the task. The final state and its event commit together. If even that state cannot be saved, work pauses and the API reports a storage error until storage is repaired and Genmubot restarted. Malformed or interrupted streams fail. A run stops at 30 minutes. Saved output is capped at 64 KiB a line, 10,000 events and 4 MiB a stream. Thinking, signature and tool-input deltas are not saved, and stream frames keep only `type` and `event`.

The daily token setting is checked before a new task starts, using recorded input/output and cache-creation tokens since local midnight; cached reads are excluded. It does not interrupt a running task or guarantee a hard ceiling. Antigravity counts the tokens its stream reports (agy 1.5.25 and newer), like the others. The historical usage chart separately covers local Codex and Claude records.

Stop kills the process group. SIGTERM and SIGINT close admission, stop every run, cancel queued work and wait for cleanup, so give a service manager at least 45 seconds before SIGKILL. After a restart, unfinished work shows as interrupted and nothing relaunches itself. A process that escapes its group, or a hard kill of the server, can leave children behind.

Delegated jobs keep their source task. Stop also cancels queued/running descendants and their pending approvals, even when the source's own turn has finished. A late result from an already approved external operation is recorded but cannot restart a stopped chain. A child's terminal state and its report commit together; a failed job reports its reason, and waiting for approval is not reported as success.

A delegated run uses the lower access tier, connector intersection and computer-use intersection of its target settings and source run's saved scope. Approval continuations keep that ceiling. Cards remain visible in the source conversation and name the actual bot that will receive the answer or operation result. A target's broader standing app grant cannot silently widen delegation: missing source grants require an approval limited to that job and its continuations.

## What has been run for real

Claude 2.1.314 on real accounts. Codex 0.165.0 with a stand-in for the model; Cursor only against stand-ins, because it is not installed here.

On 2026-11-07, the official `@anthropic-ai/claude-code-darwin-arm64` 2.1.319 package was downloaded with its npm SHA512 verified and run directly against a localhost-only synthetic Messages API. With separate HOME, `CLAUDE_CONFIG_DIR` and `ANTHROPIC_CONFIG_DIR`, no inherited proxy or personal authentication, and `CLAUDE_CODE_MAX_RETRIES=0`, it returned a streamed reply, resumed the same session, returned a terminal 401 failure, stopped a deliberately stalled request through its owned Unix process group, and replied after restart. `auth status` reported API-key authentication; only the selected synthetic key reached the fixture. No personal subscription or paid model request was used. The earlier run without the retry limit stalled on 401 until the test's 60-second bound and was stopped. This validates the official macOS CLI protocol, not Windows runtime, the Windows Job Object bridge or real-account OAuth.

References: [Codex non-interactive mode](https://learn.chatgpt.com/docs/non-interactive-mode), [Claude headless](https://code.claude.com/docs/en/headless), [Claude CLI flags](https://code.claude.com/docs/en/cli-reference), [Cursor headless](https://cursor.com/docs/cli/headless), [Claude's rules on third-party OAuth](https://code.claude.com/docs/en/legal-and-compliance).
