<div align="center">

<img src="client-rune/assets/icon-192.png" alt="Genmubot" width="76" height="76" />

# Genmubot

**开源多引擎原生 AI Bot 工作台 — Rust + [Rune](https://github.com/anomalyco/rune) 打造，本地优先，常驻桌面待命**

[官网](https://genmubot.com) · [下载](https://github.com/genmuon/genmubot/releases/latest) · [English](README.md) · [日本語](README.ja.md) · [开源架构](docs/open-core-architecture.md) · [挂件开发](docs/widgets.md) · [连接器](docs/connectors.md) · [参与贡献](CONTRIBUTING.md) · [安全策略](SECURITY.md)

[![License: AGPL-3.0](https://img.shields.io/badge/License-AGPL--3.0-blue.svg)](LICENSE)
[![Built with Rune](https://img.shields.io/badge/UI-Rune%20(Rust)-orange.svg)](https://github.com/anomalyco/rune)
[![CI](https://github.com/genmuon/genmubot/actions/workflows/ci.yml/badge.svg)](https://github.com/genmuon/genmubot/actions/workflows/ci.yml)

<br />

<img src="docs/assets/readme/hero-zh.webp" alt="Genmubot — Rust 原生多引擎 AI 工作台与系统灵动岛" width="100%" />

</div>

<br />

Genmubot 把你已有的 AI 订阅或 API Key（**Claude Code**、**Codex**、**Grok Build**、**Antigravity**、**OpenCode**，以及直连 OpenAI / Anthropic / Gemini 的 API Key）装进一个基于 Rust 的高速原生工作台（服务端 + 基于 [Rune](https://github.com/anomalyco/rune) 的 macOS / Windows / Linux 原生桌面端）。无需 Electron 内存膨胀，开源个人版无需登录 GenmuID，让长期运行的 Bot 拥有持久记忆、技能、定时任务、原生沙箱挂件、人机协同文档/表格与显式人工审批。

## 下载开源个人版

在 [GitHub Releases](https://github.com/genmuon/genmubot/releases/latest) 的 **Assets** 中选择对应的文件。部分旧版本只有源码。打开客户端就会自动启动本地服务，**无需 GenmuID，也不用安装 Rust**。使用模型仍需供应商授权，可以沿用本机 CLI 的登录状态或填写 API Key。

| 系统 | 文件 | 启动方式 |
| --- | --- | --- |
| macOS 14 及以上 · Apple 芯片 | `Genmubot-Personal-macos-arm64.dmg` | 将 **Genmubot Personal** 拖入「应用程序」后打开。 |
| macOS 14 及以上 · Intel | `Genmubot-Personal-macos-x64.dmg` | 将 **Genmubot Personal** 拖入「应用程序」后打开。 |
| Windows x64 | `Genmubot-Personal-windows-x64.exe` | 为当前用户安装，从开始菜单打开 **Genmubot Personal**。需要 Edge WebView2 运行时。 |
| Linux x64 · Ubuntu 22.04 或兼容系统 | `Genmubot-Personal-linux-x64.deb` | 用系统软件安装器打开并安装，然后启动 **Genmubot Personal**。 |
| Linux ARM64 · Ubuntu 22.04 或兼容系统 | `Genmubot-Personal-linux-arm64.deb` | 用系统软件安装器打开并安装，然后启动 **Genmubot Personal**。 |

如需免安装，Windows 可完整解压 `Genmubot-Personal-windows-x64.zip` 后打开 `GenmubotRune.exe`。Linux 可按架构解压 `Genmubot-Personal-linux-x64.tar.gz` 或 `Genmubot-Personal-linux-arm64.tar.gz`，进入解压目录运行 `./GenmubotRune`。请保留同目录下的 `bin` 文件夹。

请用同一版本的 `SHA256SUMS` 核对下载文件的 SHA-256。macOS 应用仅有临时签名，未经 Apple 公证。Windows 和 Linux 安装包未签名。系统可能弹出警告或阻止启动。

请先退出其他版本。各版本默认共用 `~/.genmubot-rune` 和端口 4438。需要隔离数据时，用 `--rune-home` 指定独立目录的绝对路径，用 `--rune-port` 指定空闲端口。

## 产品一览

<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/assets/readme/card-island-zh.webp" alt="系统灵动岛 — 不切窗口直接选选项与秒批" width="100%" />
    </td>
    <td width="50%" align="center">
      <img src="docs/assets/readme/card-widgets-zh.webp" alt="QuickJS 原生沙箱挂件与内置 IMAP/POP3 邮件客户端" width="100%" />
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/assets/readme/card-space-zh.webp" alt="人机协同资料空间 — 本地 CRDT 文档与多维表格" width="100%" />
    </td>
    <td width="50%" align="center">
      <img src="docs/assets/readme/card-connectors-zh.webp" alt="连接器、MCP 与零门槛三步迁移" width="100%" />
    </td>
  </tr>
</table>

## 核心特性

- **Rust + [Rune](https://github.com/anomalyco/rune) 原生桌面端（`client-rune/`）** — 基于 [Rune](https://github.com/anomalyco/rune) 的 GPU 加速 macOS / Windows / Linux 原生界面，零 Electron 内存膨胀，具备液态毛玻璃渲染与物理弹簧动效。（仅在 macOS / Windows 预览富文本邮件或文档时按需拉起系统 WebView；Linux 端预览由系统默认应用打开。）
- **多引擎 Bot 工作台** — 支持 Codex、Claude Code、OpenCode、Antigravity、Grok Build 以及内置直连 HTTP API Bridge（OpenAI / Anthropic / Google Gemini）。支持原生会话恢复、运行中随时接管纠偏、独立私有工作区、`MEMORY.md`、`skills/`、定时任务（按时间或监听文件变化运行）与全局搜索。
- **交互式灵动岛与分层权限/审批** — 面向单人可信本机的分层权限模型：每个 Bot 可独立设置访问档位（`只读` / `工作区` / `完全权限`；macOS/Linux 新建个人 Bot 默认完全权限以保证顺手，随时可收窄到工作区沙箱或只读，从市场安装的 Bot 默认工作区且无连接器）。Bot 提问选选项（`ask_user`）或连接器审批可在屏幕顶部灵动岛点选；SSH 部署、发邮件、操控电脑、高风险 GitHub 写入等操作在主窗口核对详情。完整信任边界见 [docs/security.md](docs/security.md)。
- **零门槛「从其他 AI 迁移」** — 在「创建新 Bot → 从其他 AI 迁移」内提供三层迁移：
  1. **粘贴记忆**：内置一键复制导出提示词，轻松从 ChatGPT / Claude / Gemini / DeepSeek 迁入长期背景与偏好；
  2. **导入文件**：原生解析 ChatGPT / Claude 官方 `.zip`、`conversations.json`、`memories.json`、`CLAUDE.md`、`AGENTS.md`、`.cursorrules` 及开放社区迁移 JSON；
  3. **本机 CLI**：只读解析本机 Codex / Claude Code JSONL 会话记录，自动扫描并脱敏密钥。
- **人机协同资料空间（`collab/`）** — 基于 CRDT（`yrs`）的本地 Markdown 文档、结构化数据表与电子表格，支持你和 Bot 实时共同编辑而不互相覆盖。
- **QuickJS 原生沙箱挂件（`widget/`）** — Bot 可编写运行在无 DOM、无 `fetch` 严格沙箱内的原生挂件（看板、PR 审阅、日程、内置 `board()` 棋盘原语），所有数据与联网权限均需主人显式授权。内置官方连接器挂件示例及 [9 款棋类示例](examples/widgets/README.md)。
- **丰富连接器与 MCP** — 内置 GitHub、GitLab、Notion、Linear、Jira、Slack、Figma、Stripe、Supabase、Vercel、Gmail、Google Drive、Google Calendar、1Password 及自定义 MCP（HTTPS / Stdio），支持按 Bot 细粒度授权与连接器写操作审批卡。
- **独立原生邮件客户端** — 完整支持 IMAP、SMTP、**POP3** 以及 Gmail / Microsoft OAuth。
- **个人消息通道** — 一键接入 Telegram、Discord、Slack，无需公网端口即可远程与 Bot 对话。
- **本地电脑操控与虚拟浏览器** — 按应用授权 Bot 操控本地桌面应用或隔离的虚拟浏览器。
- **免费助手市场** — 在「市场 › 助手」里免费发布和安装 Bot。助手包只带 Bot 的指令、技能、定时任务和挂件，不带主人的凭据和 CLI 设置，安装前校验签名。从源码编译的版本用的是本机自带的市场，设置 `GENMUBOT_MARKET_URL` 可以改用共享的市场。

## 开源与商业版本（Open-Core）

- **个人开源版（本仓库，GNU AGPL-3.0）**：完整本地自托管工作台，**无本地 Bot / 群聊 / 挂件数量限制**，GitHub 下载版和源码编译版均**无需登录 GenmuID**。
- **官方安装包、云中继/云托管与商业团队版**：官网提供签名安装包（登录 GenmuID 使用，含自愿支持者计划）、多端跨公网云中继与托管服务器，以及闭源商业团队版（多部门 RBAC 权限、公司公共空间、审批流、飞书频道、ERP 模块），用于持续反哺开源研发。

详见 [docs/open-core-architecture.md](docs/open-core-architecture.md)。

## 隐私默认与联网说明

- **上报设置**：GitHub 下载版和源码编译版默认**关闭**崩溃上报与匿名用量统计，需要时可在「设置 → 通用」开启。官方签名安装包默认开启这两项，但在欧盟/欧洲经济区、英国、瑞士以及系统未提供地区时会先询问；无论哪种都能在「设置 → 通用」关闭。用量统计只是每天的匿名计数（页面、操作类别、引擎和模型名、外观设置），不含聊天内容、文件名、链接或账号。小猫起草的报错卡片（`report_problem`）仅在你亲手点击「发送」后才会发出。
- **自动元数据请求（便利功能）**：
  - `https://genmubot.com/cdn-cgi/trace` — 首次启动、尚未设置显示币种时查询一次地区码，用来推断默认币种（USD / JPY / CNY）；不发送其他内容，设置币种后不再查询。
  - `https://api.frankfurter.dev` — 每 24 小时最多拉取一次公开汇率，用于费用换算。
  - `https://registry.npmjs.org` — 当本机已安装 Claude Code / Codex / OpenCode CLI 时，每 6 小时最多比对一次官方最新版本（绝不自动升级）。
  - `https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json` — 查看用量时每 24 小时最多拉取一次公开模型价目表，用于费用估算。
  - `stun.cloudflare.com:3478`、`stun.l.google.com:19302`、`stun1.l.google.com:19302` — 仅在你直连查看自己另一台电脑的屏幕时做 STUN 查询，用来为视频找点对点通路。
- **本机 CLI 登录共享与手动安装说明**：Genmubot 直接以你本机原有登录态运行官方 CLI（macOS 上会将 `~/Library/Keychains` 软链到独立配置目录以便 Claude Code 复用终端登录，Genmubot 本身不读取也不复制登录凭证），读取 `~/.claude` / `~/.codex` 元数据用于本机用量统计，且仅在你手动点击「设置 → 模型供应商 → 安装」时才运行各厂商官方安装脚本（详见 [docs/runners.md](docs/runners.md) 与 [docs/security.md](docs/security.md)）。
- **可选官方中转（仅主动连接对应功能时使用，支持环境变量替换）**：由于 OAuth Client Secret 无法内置进开源二进制，GitHub 一键授权与 Telegram 一键认领默认指向官方免费便利中转；如需完全独立部署，可通过环境变量替换为自建服务：
  - `GENMUBOT_GITHUB_RELAY`（默认 `https://github.genmubot.com`）
  - `GENMUBOT_TELEGRAM_RELAY`（默认 `https://telegram.genmubot.com`）
  - `GENMUBOT_REPORT_URL`（默认 `https://report.genmubot.com`）

## 从源码编译

### 环境要求
- Rust 稳定版工具链 **1.98+**（`rustup` / `cargo`，`client-rune` 使用 Rust `edition = "2024"`）与系统 C 编译器（`gcc` / `clang` / MSVC）
- macOS / Linux / Windows
- **macOS**：编译可选的电脑操控辅助程序（`helper/macos/build.sh`）需要 Xcode（Swift 6.2+）
- **Debian / Ubuntu**：`sudo apt-get install build-essential lld libxkbcommon-dev libwayland-dev libx11-dev libxcb1-dev libdbus-1-dev libfontconfig1-dev pkg-config mesa-vulkan-drivers`（无头 GPU 单测需要 `mesa-vulkan-drivers`）
- **Windows**：Visual Studio Build Tools（MSVC + Windows SDK，提供 `rc.exe`）与 Microsoft Edge WebView2 运行时（Windows 11 默认自带）

### 编译与启动

```sh
git clone https://github.com/genmuon/genmubot.git
cd genmubot

# 编译服务端。桌面客户端会自己启动这个程序（target/debug/genmubot）。
cargo build --locked --manifest-path server/Cargo.toml --bins

# 编译并打开桌面客户端
cargo run --locked --manifest-path client-rune/Cargo.toml --bin GenmubotRune
```

客户端的数据放在 `~/.genmubot-rune`，它启动的服务端监听 `127.0.0.1:4438`。官方安装包用的是同一个目录和端口。如果已经装了官方版，或者想把开发用的数据分开，给源码版单独指定：

```sh
cargo run --locked --manifest-path client-rune/Cargo.toml --bin GenmubotRune -- \
  --rune-home "$HOME/genmubot-dev" --rune-port 4500
```

要启动别处的服务端程序（例如 release 版），设置 `GENMUBOT_SERVER`。

桌面端编译时使用 [genmuon/rune](https://github.com/genmuon/rune)，它是 Genmubot 维护的 [Rune](https://github.com/anomalyco/rune) 分支，具体提交固定在 `client-rune/Cargo.toml` 里。

### 检查

CI 跑的格式、lint 和测试命令列在 [CONTRIBUTING.md](CONTRIBUTING.md#local-development--verification)。

## 文档

- [开源架构](docs/open-core-architecture.md)
- [Bot 工作台](docs/bot-workbench.md) · [运行引擎](docs/runners.md)
- [从其他 AI 迁移与本机 CLI 记录](docs/history.md)
- [资料空间（文档与表格）](docs/space.md) · [附件](docs/attachments.md)
- [挂件](docs/widgets.md) · [挂件示例](examples/widgets/README.md)
- [连接器](docs/connectors.md) · [MCP](docs/mcp.md)
- [电脑操控](docs/computer-use.md) · [安全](docs/security.md) · [API](docs/api.md)

## 参与贡献、安全与许可

- **参与贡献**：欢迎提交新连接器、挂件示例、AI 迁移解析器、Bug 修复与多语言翻译，详见 [CONTRIBUTING.md](CONTRIBUTING.md)（含 CLA 说明）。
- **安全反馈**：请按 [SECURITY.md](SECURITY.md) 通过私密通道报告漏洞。
- **开源协议**：Copyright © 2026 GenmuTechnology Co., Ltd.，以 GNU Affero General Public License v3.0 开源（[LICENSE](LICENSE)）。
- **行为准则**：参与本项目的每个人都遵守 [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md)。
- **商标声明**：「Genmubot」及相关标识受商标保护，详见 [TRADEMARKS.md](TRADEMARKS.md)。
