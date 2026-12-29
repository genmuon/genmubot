<div align="center">

<img src="client-rune/assets/icon-tile.png" alt="Genmubot" width="112" height="112" />

# Genmubot

**A native desktop app for AI Bots that remember your projects and work together.**

Use a subscription, API key, or local model.<br />The open-source Personal Edition runs locally on macOS, Windows, and Linux. No GenmuID required.

[Download source (ZIP)](https://github.com/genmuon/genmubot/archive/refs/heads/main.zip) · [Quick start](#quick-start) · [Build](#building-from-source) · [Docs](#documentation) · [Website](https://genmubot.com)

[![AGPL-3.0](https://img.shields.io/badge/License-AGPL--3.0-blue.svg)](LICENSE) [![CI](https://github.com/genmuon/genmubot/actions/workflows/ci.yml/badge.svg)](https://github.com/genmuon/genmubot/actions/workflows/ci.yml)

**English** · [简体中文](README.zh-CN.md) · [日本語](README.ja.md)

<a href="docs/assets/readme/hero-en.webp">
  <picture>
    <source media="(max-width: 640px)" srcset="docs/assets/readme/compact-en.webp" />
    <img src="docs/assets/readme/hero-en.webp" alt="Five Bots plan a desktop release. Testing and writing release notes run in parallel before the final review." width="100%" />
  </picture>
</a>

</div>

## Quick start

1. Open **Genmubot Personal** and choose your language. Genmubot checks for a command-line tool (CLI) you're already signed in to.
2. If **Connect a model** appears, [choose how to connect](#connect-a-model).
3. Set up your **Main Bot**. Windows requires your consent to let this Bot read and write all files accessible to your account. Select **Done**.
4. Send this example to the starred Bot.

> Turn these meeting notes into a table with a task, owner, and due date for each row. Maya will send the draft on Wednesday. Leo will review it on Friday.

You should see two rows. Under the reply, choose **More actions → Save to Space** to keep an editable copy.

### Connect a model

| What you have | What to choose |
| --- | --- |
| An AI subscription | Choose **Use my AI subscription** and sign in to Codex, Claude Code, Grok Build, or Antigravity. |
| An API key | Choose **Use an API key**, select OpenAI, Anthropic, or another provider, and enter your key. For Gemini, select **Google** and use your Google AI Studio key. |
| A local model | Start the local server in Ollama or LM Studio and make sure it lists a model. Choose **Use an API key**, select the local service, then **Connect local model**. No key is required. |
| No subscription or key | Choose **Use free models** to set up OpenCode. The models run on the provider's servers. |

Add providers in **Settings → Model providers**. Switch models beside the message box. The **Effort** slider appears for models with multiple levels. For setup help, open **Ask Kitty** from the avatar menu.

<p align="center">
  <img src="docs/assets/readme/models-en.webp" alt="The model picker shows GPT-5.5 selected in Codex with effort set to High." width="620" />
</p>

## What you can do

Give a Bot the order counts for Monday through Sunday and ask it to plot them. Select the chart title to pin it to the sidebar.

<p align="center">
  <img src="docs/assets/readme/chart-en.webp" alt="Daily orders peaked at 84 on Saturday. The week totaled 336 orders, averaging 48 per day." width="620" />
</p>

- **Organize your projects.** Give each Bot a folder, instructions, memory, and skills. In the Bot list, select **+ → New Bot → Migrate from another AI** to import ChatGPT or Claude history. Use **New conversation** to start another task with the same Bot.
- **Turn a reply into a recurring report.** Connect your calendar and ask a Bot to summarize today's meetings. Choose **More actions → Schedule this report** and check the source, time, and format. After two comparable reports, select **Changes** to see what's different.
- **Split a task across Bots.** Choose **New → New collaboration**, select 2 to 6 Bots, and pick a lead. Send the lead your request. Review the task flow before selecting **Confirm and start**.
- **Build a desktop widget.** Ask a Bot to make a checklist with due dates. Drag the widget onto your desktop. Shrink the Bot list to a Dynamic Island to see when a Bot needs you.
- **Work with files and apps.** Edit documents and tables together in **Space**. Send and receive mail, connect apps such as GitHub and Notion, or chat with a Bot through Telegram, Slack, or Discord.
- **Reuse a skill.** In **Market → Skills**, paste a public GitHub link to a Markdown file or a folder with a `SKILL.md`. Pick the Bot that should use it. Genmubot imports the instructions without downloading adjacent scripts.
- **Check your usage.** Open **Usage** to compare token counts by Bot and export a CSV. API spending and the estimated value of subscription usage appear separately.
- **Review code.** In **Settings → General → Advanced settings**, turn on **Developer mode** for the code and terminal panels, custom MCP servers, and GitHub pull request reviews.

## Permissions and privacy

Check each Bot's **Permissions & apps** before giving it a project. On macOS and Linux, new personal Bots default to **Full** access, so they can work outside the project folder. Choose **Workspace** or **Read-only** where supported. The shield beside the message box controls **Approvals**. Find pending requests in **Needs you**. [Access by engine](docs/runners.md#access-tiers) · [Security model](docs/security.md)

Your workbench runs locally. Remote models receive prompts and any context sent with them. Connected services receive the requests you make through them. A CLI can share its sign-in with your terminal, so signing out can affect both.

GitHub downloads and source builds send no usage statistics to Genmubot. Automatic error reporting is off by default. You can enable it in **Settings → General → Advanced settings**. If **Ask Kitty** drafts a problem report, it goes to the developers only after you select **Send**.

<details>
<summary>Network requests and self-hosted relays</summary>

- Before you save a currency, Genmubot can use the country code from `genmubot.com/cdn-cgi/trace` to suggest one. It gets exchange rates from `api.frankfurter.dev`.
- The app checks `registry.npmjs.org` for CLI versions. It runs a provider's installer only when you request it. Claude Code and Codex can query your remaining subscription limits.
- **Usage** reads local CLI history to count tokens. Genmubot can fetch [LiteLLM's public model data](https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json) to estimate costs and context limits.
- Direct screen connections can use Cloudflare and Google STUN servers to find a route between your computers.

To use your own endpoints, set the corresponding environment variables before launching Genmubot.

| Service | Variable | Default |
| --- | --- | --- |
| GitHub OAuth | `GENMUBOT_GITHUB_RELAY` | `https://github.genmubot.com` |
| Telegram setup | `GENMUBOT_TELEGRAM_RELAY` | `https://telegram.genmubot.com` |
| Crash and problem reports | `GENMUBOT_REPORT_URL` | `https://report.genmubot.com` |

</details>

## Building from source

### Prerequisites

Install Git, Python 3.11+, stable Rust 1.99+ and a C compiler. The desktop client uses official [Rune](https://github.com/anomalyco/rune) sources pinned in [Cargo.toml](client-rune/Cargo.toml) with a [local patch](client-rune/rune.patch).

- **macOS** · Install Xcode Command Line Tools. The optional [Computer Use helper](helper/macos/build.sh) needs Xcode with Swift 6.2 or later.
- **Windows** · Install Visual Studio Build Tools with MSVC, the Windows SDK, and the Edge WebView2 Runtime.
- **Debian or Ubuntu** · Install the system libraries below. The Mesa package supplies software Vulkan for headless GPU tests.

```sh
sudo apt-get install build-essential lld libxkbcommon-dev libxkbcommon-x11-0 \
  libwayland-dev libx11-dev libxcb1-dev libdbus-1-dev libfontconfig1-dev \
  pkg-config mesa-vulkan-drivers
```

### Run the desktop app

Build the server first. The client starts it automatically.

```sh
git clone https://github.com/genmuon/genmubot.git
cd genmubot
python3 scripts/prepare-rune.py
cargo build --locked --manifest-path server/Cargo.toml --bins
cargo run --locked --manifest-path client-rune/Cargo.toml --bin GenmubotRune
```

The default profile is `~/.genmubot-rune` and the server listens on `127.0.0.1:4438`. For a development profile, replace the last command with the following. Use a new absolute path and a free port.

```sh
cargo run --locked --manifest-path client-rune/Cargo.toml --bin GenmubotRune -- \
  --rune-home "$HOME/genmubot-dev" --rune-port 4500
```

The separate profile still uses your computer's CLI logins. To use a different server binary, set `GENMUBOT_SERVER` to its absolute path.

## Documentation

The desktop app supports [15 languages](shared/locales/). The guides below are in English.

- **Using Genmubot** · [Bots](docs/bot-workbench.md) · [Models and CLIs](docs/runners.md) · [Importing history](docs/history.md) · [Space](docs/space.md) · [Attachments](docs/attachments.md) · [Computer Use](docs/computer-use.md)
- **Extending Genmubot** · [Connectors](docs/connectors.md) · [MCP](docs/mcp.md) · [Widgets](docs/widgets.md) · [Examples](examples/widgets/README.md) · [API](docs/api.md)
- **Design and development** · [Product](docs/PRODUCT.md) · [Design](docs/DESIGN.md) · [UI terms](docs/product-terms.md) · [Motion](docs/motion.md) · [Regression checks](docs/properties.md) · [Desktop testing](docs/verification.md)

This repository contains the open-source Personal Edition. The [website](https://genmubot.com) distributes signed installers separately. Team services and mobile apps are outside this repository. [Edition comparison](docs/open-core-architecture.md)

## Contributing

Ask questions in [Discussions](https://github.com/genmuon/genmubot/discussions). Before opening a pull request, read the [contribution guide](CONTRIBUTING.md) for local checks and the contributor license agreement. Follow the [code of conduct](CODE_OF_CONDUCT.md). Report vulnerabilities privately using the [security policy](SECURITY.md).

Genmubot uses [Rune](https://github.com/anomalyco/rune) for the native interface, [yrs](https://github.com/y-crdt/y-crdt) for live editing, and [QuickJS](https://bellard.org/quickjs/) through [rquickjs](https://github.com/DelSkayn/rquickjs) for sandboxed widgets. See the credits for [provider logos](client-rune/assets/provider-logos/README.md) and [emoji data](shared/emoji/README.md).

Copyright © 2026 GenmuTechnology Co., Ltd. · [GNU AGPL-3.0](LICENSE) · [Trademarks](TRADEMARKS.md)
