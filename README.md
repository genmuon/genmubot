<div align="center">

<img src="client-rune/assets/icon-192.png" alt="Genmubot" width="76" height="76" />

# Genmubot

**Open-source multi-engine AI agent workbench — native Rust & [Rune](https://github.com/anomalyco/rune), local-first, always at hand.**

[Website](https://genmubot.com) · [Download](https://github.com/genmuon/genmubot/releases/latest) · [Quick Start](#quick-start) · [Docs](#documentation) · [Discussions](https://github.com/genmuon/genmubot/discussions) · [Contributing](CONTRIBUTING.md) · [简体中文](README.zh-CN.md) · [日本語](README.ja.md)

[![License: AGPL-3.0](https://img.shields.io/badge/License-AGPL--3.0-blue.svg)](LICENSE)
[![Built with Rune](https://img.shields.io/badge/UI-Rune%20(Rust)-orange.svg)](https://github.com/anomalyco/rune)
[![CI](https://github.com/genmuon/genmubot/actions/workflows/ci.yml/badge.svg)](https://github.com/genmuon/genmubot/actions/workflows/ci.yml)

<br />

<img src="docs/assets/readme/hero-en.webp" alt="Genmubot with the Bot list and GitHub pull requests on the left, chat in the middle, and the selected Bot’s conversation picker on the right" width="100%" />

</div>

<br />

Genmubot gives your existing AI subscriptions and API keys (**Claude Code**, **Codex**, **Grok Build**, **Antigravity**, **OpenCode**, and **OpenAI / Anthropic / Gemini API keys**) a fast native desktop home built in Rust (server + native macOS / Windows / Linux client on [Rune](https://github.com/anomalyco/rune)). Give long-lived bots persistent memory, skills, routines, sandboxed native widgets, real-time co-edited docs/tables, and explicit human-in-the-loop approvals — with zero Electron bloat and no account required when self-hosted.

## Download the Personal Edition

Choose your package under **Assets** in [GitHub Releases](https://github.com/genmuon/genmubot/releases/latest). Older releases may only have source code. The app starts its own local server. **No GenmuID or Rust toolchain is required.** Model providers still require their own authorization, such as an existing CLI login or API key.

| Platform | File | Open |
| --- | --- | --- |
| macOS 14+ · Apple silicon | `Genmubot-Personal-macos-arm64.dmg` | Drag **Genmubot Personal** to Applications and open it. |
| macOS 14+ · Intel | `Genmubot-Personal-macos-x64.dmg` | Drag **Genmubot Personal** to Applications and open it. |
| Windows x64 | `Genmubot-Personal-windows-x64.exe` | Install for your Windows account and open **Genmubot Personal** from Start. Requires the Edge WebView2 Runtime. |
| Linux x64 · Ubuntu 22.04 or compatible | `Genmubot-Personal-linux-x64.deb` | Open in your package manager, install, then launch **Genmubot Personal**. |
| Linux ARM64 · Ubuntu 22.04 or compatible | `Genmubot-Personal-linux-arm64.deb` | Open in your package manager, install, then launch **Genmubot Personal**. |

For a portable copy, extract the entire `Genmubot-Personal-windows-x64.zip` and open `GenmubotRune.exe`. On Linux, extract `Genmubot-Personal-linux-x64.tar.gz` or `Genmubot-Personal-linux-arm64.tar.gz` and run `./GenmubotRune` in the extracted folder. Keep the adjacent `bin` folder in place.

Compare the file's SHA-256 with `SHA256SUMS` from the same release. The macOS app has an ad hoc signature and no Apple notarization. Windows and Linux packages are unsigned. Your OS may warn or block startup:

- **macOS**: if the app is blocked, open *System Settings → Privacy & Security* and click **Open Anyway** next to Genmubot Personal.
- **Windows**: if SmartScreen appears, click **More info**, then **Run anyway**.

Quit other editions first. The default profile (`~/.genmubot-rune`) and port (4438) are shared. To keep data separate, pass `--rune-home` with an absolute path and `--rune-port` with an unused port.

## Quick Start

1. **Open Genmubot Personal.** It starts its own local server. No sign-up.
2. **Connect one model provider.** Genmubot can use a CLI you’re already signed in to. If prompted, pick one CLI, enter an API key, or choose OpenCode’s free models. Confirm the appearance and set up your main Bot. You can add more providers later in *Settings → Model providers*.
3. **Talk to your main Bot** (the one with the star). Try: *"Make me a daily to-do widget with checkboxes and due dates."*
4. **Add more Bots** with *New → Create new Bot*, one per job. To bring your context along, choose *Migrate from another AI*.
5. **Work with several Bots.** Choose *New → Create collaboration*, select 2–6 Bots and choose a lead. Send the lead your request, review the task flow and select *Confirm and start*.

For help, choose *Ask Kitty* from the avatar menu or beside an error. *Back* returns you to your conversation.

Writing code? Turn on **Developer mode** in *Settings → General* for the GitHub widget, PR cards, and Code and Terminal panes.

## See It in Action

<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/assets/readme/card-widgets-en.webp" alt="Sandboxed QuickJS Native Widgets and Built-in IMAP/POP3 Mail Client" width="100%" />
    </td>
    <td width="50%" align="center">
      <img src="docs/assets/readme/card-island-en.webp" alt="Dynamic Island: see that a Bot is working or needs you, then click to open the list" width="100%" />
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/assets/readme/card-space-en.webp" alt="Human + Bot CRDT Co-Edited Docs and Tables" width="100%" />
    </td>
    <td width="50%" align="center">
      <img src="docs/assets/readme/card-connectors-en.webp" alt="Connectors, MCP, and Zero-Friction AI Migration" width="100%" />
    </td>
  </tr>
</table>

<details>
<summary><b>More screenshots</b>: Bot avatars and Developer mode</summary>
<br />
<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/assets/readme/shot-avatars-en.webp" alt="Bot avatar picker with hats, styles, and body and face colors" width="100%" /><br />
      <sub>Give every Bot its own look</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/assets/readme/shot-context-en.webp" alt="Chat with the context panel showing how much of the context window is used" width="100%" /><br />
      <sub>See what fills the context window</sub>
    </td>
  </tr>
  <tr>
    <td colspan="2" align="center">
      <img src="docs/assets/readme/shot-pr-card-en.webp" alt="In-app pull request card with Discussion, Files and Checks tabs and a Hand off to Bot button" width="70%" /><br />
      <sub>Review PRs and hand them to a Bot (Developer mode)</sub>
    </td>
  </tr>
</table>
</details>

## Highlights

- **Native Rust & [Rune](https://github.com/anomalyco/rune) Desktop UI (`client-rune/`)** — GPU-accelerated native macOS, Windows, and Linux client built on [Rune](https://github.com/anomalyco/rune) with zero Electron bloat, liquid-glass rendering, spring motion, and a low memory footprint. (On macOS and Windows, the OS WebView is only loaded on demand for rich HTML mail and document previews; on Linux previews open in your external app.)
- **Multi-Engine Bot Workbench** — Run long-lived bots via Codex, Claude Code, OpenCode, Antigravity, Grok Build, or the built-in direct HTTP API bridge (OpenAI, Anthropic, Google Gemini). Native session resume, mid-run steering, per-bot private workspaces, persistent `MEMORY.md`, `skills/`, routines, and global search.
- **Bot access and approvals** — Each Bot has its own access level (`Read-only`, `Workspace`, `Full`). On macOS and Linux, Bots you create start with `Full`. You can reduce access at any time. Find pending questions and approvals under **Needs you** in the Bot sidebar. Open a question to reply in its original chat. Review high-risk actions such as SSH deployments, sending mail, computer use and destructive GitHub writes in the main window. See [docs/security.md](docs/security.md) for the exact trust model and sandbox boundaries.
- **Dynamic Island & Desktop Widgets** — Drag the Bot list or any widget out of the main window onto your desktop, then shrink it to an icon. The Bot list, Usage, Mail, GitHub and Calendar can also become a Dynamic Island. While a Bot works or something waits for you, the Bot list's island widens to say so and shows how many requests are waiting; click it to open the list, then answer in the chat.
- **Zero-Friction AI Migration** — Migrate from ChatGPT, Claude, Gemini, DeepSeek, or local CLI tools right inside *Create new Bot → Migrate from another AI*:
  1. **Paste Memory** (one-click export prompt to summarize your context from any AI)
  2. **Import Files** (ChatGPT & Claude official `.zip` / `conversations.json` / `memories.json`, `CLAUDE.md`, `AGENTS.md`, `.cursorrules`, and open migration JSON)
  3. **Local CLI** (read-only Codex & Claude Code JSONL transcripts with automatic secret scanning & redaction)
- **Human + Bot Co-Edited Space (`collab/`)** — Local Markdown docs, structured tables, and spreadsheets powered by CRDT (`yrs`) so you and your bots can edit the same document simultaneously without clobbering each other.
- **Sandboxed QuickJS Native Widgets (`widget/`)** — Bots build interactive native UI widgets (dashboards, trackers, PR reviews, calendars, custom board games) running inside a strict DOM-less, fetch-less QuickJS sandbox with explicit data/network approvals. Includes official connector widgets and [nine board-game examples](examples/widgets/README.md).
- **Connectors & MCP** — Connect GitHub, GitLab, Notion, Linear, Jira, Slack, Figma, Stripe, Supabase, Vercel, Gmail, Google Drive, Google Calendar, 1Password, and custom MCP servers (HTTPS / Stdio), with configurable per-bot connector scopes and write-approval cards.
- **Built-in Mail Client** — Native IMAP, SMTP, **POP3**, and Gmail/Microsoft OAuth mail support.
- **Personal Channels** — Talk to your bots via Telegram, Discord, and Slack without exposing any public port.
- **Local Computer Use & Virtual Browser** — Let approved bots inspect and drive local desktop apps or a sandboxed browser with per-app consent.
- **Developer Mode** — Turn it on in *Settings → General* for a coding cockpit: each chat's repo, branch and PR at a glance, Code and Terminal panes, a GitHub widget with every Bot's PRs, and in-app PR cards with Discussion, Files and Checks tabs that you can hand to any Bot.
- **Usage at a Glance** — The screen-edge bar shows remaining subscription limits. Usage lists runs and tokens by Bot and shows API spend separately from the estimated value of subscription use.
- **Make It Yours** — Give each Bot its own avatar (27 hats and outfits, colors, and plain, glass, fluffy, meme or portrait styles) and theme the app with flowing glass, solid or soft clay, in light or dark.
- **Starter Templates & Skill Import** — Create ready-to-use Bots in one click from *Market → Assistants*, connect 200+ apps under *Market → Apps*, or import Markdown skills directly from public GitHub links under *Market → Skills*. Every installed template becomes a normal Bot in your workbench that you own and can edit freely.

## Open-Core Editions

Genmubot follows an Open-Core model:

- **Personal Edition (this repository, GNU AGPL-3.0)** — Complete local self-hosted workbench with **no limit on local Bots, collaborations, or widgets** and **no GenmuID required** for GitHub downloads or source builds.
- **Official Desktop Packages, Cloud Relay/Hosting & Enterprise Team Edition** — Signed macOS/Windows/Linux installers via GenmuID, optional Supporter plan, multi-device Cloud Relay & managed cloud hosting, and the proprietary Team/Enterprise Edition (multi-user RBAC, company shared spaces, approval workflows, Feishu channel, and ERP modules) are maintained separately to sustainably fund open-source development.

See [docs/open-core-architecture.md](docs/open-core-architecture.md) for the exact module boundary.

## Privacy & Network Requests

- **Telemetry**: GitHub downloads and source builds do **not** send crash reports or usage statistics unless you opt in from *Settings → General*. The official signed installers turn both on by default, except in the EU/EEA, the UK, Switzerland, and when the system reports no region, where they ask first; either way they can be turned off in *Settings → General*. Usage statistics are anonymous daily counts (pages, action kinds, engine and model names, look settings), never chats, file names, links or accounts. Genmubot sends a report drafted through *Ask Kitty* (`report_problem`) only after you click Send on the approval card.
- **Automatic metadata requests (convenience lookups)**:
  - `https://genmubot.com/cdn-cgi/trace` — queried once on first launch, before any display currency is saved, to infer a default display currency (`USD` / `JPY` / `CNY`) from the country code. Nothing else is sent; it is not repeated once a currency is saved.
  - `https://api.frankfurter.dev` — refreshed at most once every 24h for public currency exchange rates.
  - `https://registry.npmjs.org` — when Claude Code, Codex, or OpenCode CLI is installed locally, checked at most once every 6h to detect newer CLI versions (upgrades are always manual).
  - `https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json` — refreshed at most once every 24h when viewing usage to estimate token costs.
  - `stun.cloudflare.com:3478`, `stun.l.google.com:19302`, `stun1.l.google.com:19302` — STUN lookups, only while you view one of your own computers' screens directly, to find a peer-to-peer path for the video.
- **Local CLI profile sharing & manual installers**: Genmubot runs official CLIs (`claude`, `codex`, etc.) unmodified against your OS login (on macOS, symlinking `~/Library/Keychains` into its isolated profile so Claude Code can use your normal terminal login without copying tokens), reads `~/.claude` / `~/.codex` metadata for local usage tracking, and runs a vendor’s installer only when you request an installation during setup or in *Settings → Model providers* (see [docs/runners.md](docs/runners.md) and [docs/security.md](docs/security.md)).
- **Self-hosted relay overrides (only used when you connect the feature)**: Because OAuth client secrets cannot be embedded in open-source binaries, one-click GitHub OAuth and Telegram bot claiming default to optional official relays. Override any endpoint with your own relay via environment variables:
  - `GENMUBOT_GITHUB_RELAY` (default `https://github.genmubot.com`)
  - `GENMUBOT_TELEGRAM_RELAY` (default `https://telegram.genmubot.com`)
  - `GENMUBOT_REPORT_URL` (default `https://report.genmubot.com`)

## Building from Source

### Prerequisites
- Stable Rust toolchain **1.98+** (`rustup` / `cargo`; `client-rune` uses Rust `edition = "2024"`) and a system C compiler (`cc` / `gcc` / `clang` / MSVC)
- macOS, Linux, or Windows
- **macOS**: Xcode (Swift 6.2+) if building the optional Computer Use helper (`helper/macos/build.sh`)
- **Debian / Ubuntu**: `sudo apt-get install build-essential lld libxkbcommon-dev libwayland-dev libx11-dev libxcb1-dev libdbus-1-dev libfontconfig1-dev pkg-config mesa-vulkan-drivers` (`mesa-vulkan-drivers` is needed for headless GPU tests)
- **Windows**: Visual Studio Build Tools with MSVC + Windows SDK (`rc.exe`), and Microsoft Edge WebView2 runtime (preinstalled on Windows 11)

### Build & Run

```sh
git clone https://github.com/genmuon/genmubot.git
cd genmubot

# Build the server. The desktop client starts this binary (target/debug/genmubot) by itself.
cargo build --locked --manifest-path server/Cargo.toml --bins

# Build and open the desktop client
cargo run --locked --manifest-path client-rune/Cargo.toml --bin GenmubotRune
```

The client keeps its data in `~/.genmubot-rune`, and its server listens on `127.0.0.1:4438`. The official desktop app uses the same folder and port. If it is installed, or you want a development copy kept apart, give the source build its own:

```sh
cargo run --locked --manifest-path client-rune/Cargo.toml --bin GenmubotRune -- \
  --rune-home "$HOME/genmubot-dev" --rune-port 4500
```

Set `GENMUBOT_SERVER` to start a server binary from another path, such as a release build.

The client builds against [genmuon/rune](https://github.com/genmuon/rune), Genmubot's fork of [Rune](https://github.com/anomalyco/rune), pinned to a commit in `client-rune/Cargo.toml`.

### Checks

The format, lint and test commands CI runs are listed in [CONTRIBUTING.md](CONTRIBUTING.md#local-development--verification).

## Documentation

*The docs linked below are in English. Localized overviews are available in [简体中文](README.zh-CN.md) and [日本語](README.ja.md); the desktop app UI ships with 15 languages under `shared/locales/`.*

**Using Genmubot**
- [Bots](docs/bot-workbench.md) · [Runners (Codex, Claude Code, …)](docs/runners.md) · [AI Migration & Local CLI History](docs/history.md)
- [Space: docs, tables & files](docs/space.md) · [Attachments](docs/attachments.md)
- [Connectors](docs/connectors.md) · [Computer Use](docs/computer-use.md) · [Security model](docs/security.md)

**Building on Genmubot**
- [Widgets](docs/widgets.md) · [Widget Examples](examples/widgets/README.md) · [MCP Bridge](docs/mcp.md) · [API](docs/api.md)

**Contributing to Genmubot**
- [Product](docs/PRODUCT.md) · [Design](docs/DESIGN.md) · [Open-Core Architecture](docs/open-core-architecture.md) · [Product Terms (UI wording)](docs/product-terms.md) · [Motion](docs/motion.md) · [Invariants of Fixed Bugs](docs/properties.md)

## Contributing, Security & License

- **Contributing**: PRs for new connectors, widget examples, AI migration parsers, bug fixes, and translations are welcome! Please read [CONTRIBUTING.md](CONTRIBUTING.md) (includes CLA details). For questions and ideas, use [Discussions](https://github.com/genmuon/genmubot/discussions).
- **Security**: Report vulnerabilities privately per [SECURITY.md](SECURITY.md).
- **License**: Copyright © 2026 GenmuTechnology Co., Ltd. Licensed under the GNU Affero General Public License v3.0 ([LICENSE](LICENSE)).
- **Code of Conduct**: Everyone taking part follows [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).
- **Trademarks**: "Genmubot" and its logos are protected trademarks; see [TRADEMARKS.md](TRADEMARKS.md).

## Acknowledgements

Genmubot stands on the work of the open-source community, especially [Rune](https://github.com/anomalyco/rune) and its team for the native UI, [y-crdt / yrs](https://github.com/y-crdt/y-crdt) for real-time co-editing, and [QuickJS](https://bellard.org/quickjs/) via [rquickjs](https://github.com/DelSkayn/rquickjs) for the widget sandbox. Bundled third-party data and assets list their sources next to them (for example [provider logos](client-rune/assets/provider-logos/README.md) and [emoji data](shared/emoji/README.md)).
