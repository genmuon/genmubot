# Open-Core Architecture (Dual-Repo Plugin Boundary)

Genmubot uses a clean **dual-repo Open-Core plugin architecture**:

- **Open-Source Upstream (`genmuon/genmubot`, GNU AGPL-3.0)** — This repository. Contains the complete self-hosted personal workbench (`server`, `client-core`, `client-rune`, `widget`, `collab`, `shared`, `helper`) with **no paid gating, no commercial Cargo dependencies, and no `enterprise` feature flags**. A source build runs fully local with no account. The client also carries the sign-in screens (GenmuID, Google, Apple), account and plan pages, and update channel that the official signed installers use; they stay off in a source build, which goes straight to local setup.
- **Private Commercial Overlay (`genmuon/genmubot-enterprise`)** — Mounts this repository as an `oss/` git submodule and layers commercial crates (`enterprise-server`, `enterprise-ui`, `enterprise-phone`) on top via Rust trait hooks, layered i18n overlays, and manual extensions. It builds the official signed website installers (macOS, Windows, Linux), Cloud Relay/Hosting integration, closed-source companion mobile apps, and the Team/Enterprise Edition.

## Plugin Seams

The open-source crates expose typed extension traits with built-in no-op / personal-mode defaults so the private commercial overlay can mount Team/Enterprise modules without forking the core:

| Crate | Extension Seam | Open-Source Default |
|---|---|---|
| `client-core` | `transport::TransportBackend` | Direct local / Tailscale HTTP + WebSocket |
| `server` | `hooks::ServerHooks`, `hooks::MarketHooks`, channel & tool registries, `cat::register_extra_manual` | Pure local Personal Edition (no billing, no team RBAC, no ERP) |
| `client-rune` | `hooks::ClientHooks`, `i18n::register_overlay` | Pure local Personal Edition (no account gate, no commercial panels) |

## What Is Included in the Open-Source Personal Edition

Everything an individual power user needs to self-host Genmubot with **no local bot, group, or widget limits** and **no account required**:

- **Core Bot Workbench**: Long-lived bots, native session resume, Codex / Claude Code / Grok Build / Antigravity / OpenCode / Direct API Bridge (OpenAI, Anthropic, Gemini), Memory, Skills, Routines, Chat Search.
- **Personal Space (`collab/`)**: Local Markdown documents, tables, and spreadsheets with real-time human + Bot CRDT co-editing.
- **QuickJS Widgets (`widget/`) & Dedicated Connector Widgets**: Sandboxed native widgets + built-in `board()` primitive + official examples (GitHub PR, Notion, Google Calendar, `examples/widgets/board-games.js`).
- **Standalone Mail Client**: Full IMAP, SMTP, and **POP3** support + Gmail / Microsoft OAuth.
- **Personal Channels**: Telegram, Slack, Discord.
- **Local Computer Use & Virtual Browser**: Personal local screen control and sandboxed browser.
- **Free Bot Market**: Publish and install bots from Market › Assistants at no charge; a source build runs its own local market until `GENMUBOT_MARKET_URL` names a shared one (see [market.md](market.md)).
- **3-Tab AI Migration**: Paste memory (with one-click export prompt), import ChatGPT/Claude `.zip`/`conversations.json`/`memories.json` & `CLAUDE.md`/`AGENTS.md`/`.cursorrules`, and read local Codex / Claude Code CLI logs.

## Privacy Defaults & Optional Official Relays

- **Telemetry off by default**: In open-source builds, automatic crash reporting and anonymous usage stats are **disabled by default** (opt-in from *Settings → General*). Problem reports drafted by the built-in Cat assistant (`report_problem`) are never sent without explicit owner approval on the confirmation card.
- **Optional relays & self-hosted overrides**: OAuth client secrets cannot be embedded in open-source client binaries, so one-click GitHub OAuth and Telegram bot claiming default to optional official relays. You can point all three endpoints to your own relay servers via environment variables:
  - `GENMUBOT_GITHUB_RELAY` (default: `https://github.genmubot.com`)
  - `GENMUBOT_TELEGRAM_RELAY` (default: `https://telegram.genmubot.com`)
  - `GENMUBOT_REPORT_URL` (default: `https://report.genmubot.com`)

## Proprietary Modules (Maintained in `genmuon/genmubot-enterprise`)

Maintained strictly outside this repository:
- **Team Edition & Japanese ERP**: Multi-user RBAC, company shared spaces, attendance, leave, payroll, expense approvals, invoicing, accounting books, and Feishu channel.
- **Commercial Account, Billing & Cloud Relay**: GenmuID cloud login, Stripe/Alipay billing, managed cloud hosting, multi-machine work computer relay, and signed desktop auto-update channels.
- **Companion Mobile Apps**: Native iOS and Android apps (free on App Store / Google Play).

## Local Verification

The format, lint and test commands CI runs are listed in [CONTRIBUTING.md](../CONTRIBUTING.md#local-development--verification).
