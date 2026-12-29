<div align="center">

<img src="client-rune/assets/icon-tile.png" alt="Genmubot" width="112" height="112" />

# Genmubot

**在桌面上管理多个 AI Bot，让它们记住项目进度、分工协作。**

支持 AI 订阅、API Key 和本地模型。<br />开源个人版适用于 macOS、Windows 和 Linux，无需注册 GenmuID。

[下载源码 (ZIP)](https://github.com/genmuon/genmubot/archive/refs/heads/main.zip) · [快速上手](#快速上手) · [从源码编译](#从源码编译) · [文档](#文档) · [官网](https://genmubot.com)

[![AGPL-3.0](https://img.shields.io/badge/License-AGPL--3.0-blue.svg)](LICENSE) [![CI](https://github.com/genmuon/genmubot/actions/workflows/ci.yml/badge.svg)](https://github.com/genmuon/genmubot/actions/workflows/ci.yml)

[English](README.md) · **简体中文** · [日本語](README.ja.md)

<a href="docs/assets/readme/hero-zh.webp">
  <picture>
    <source media="(max-width: 640px)" srcset="docs/assets/readme/compact-zh.webp" />
    <img src="docs/assets/readme/hero-zh.webp" alt="五个 Bot 分工准备桌面版更新。核对清单后，测试和撰写更新说明同时进行，最后统一复核。" width="100%" />
  </picture>
</a>

</div>

## 快速上手

1. 打开 **Genmubot Personal**，选择语言。应用会检查本机已登录的命令行工具（CLI）。
2. 如果出现「连接模型」，[选择接入方式](#连接模型)。
3. 设置「主 Bot」。在 Windows 上，需明确允许这个 Bot 读写当前用户有权访问的所有文件。
4. 点「完成」进入工作台，把下面这段话发给带星标的 Bot。

> 把这段会议记录整理成表格，分成任务、负责人和截止日期三列。小林周三交初稿，阿明周五审稿。

回复里应该有两行任务。点回复下方的「更多操作 → 存到资料空间」，就能保存一份可继续编辑的文档。

### 连接模型

| 已有条件 | 操作 |
| --- | --- |
| AI 订阅 | 点「使用我的 AI 订阅」，选择 Codex、Claude Code、Grok Build 或 Antigravity 登录。 |
| API Key | 点「使用 API Key」，选择 OpenAI、Anthropic 等供应商，填写密钥。使用 Gemini 时，选择 Google，填写 Google AI Studio 的密钥。 |
| 本地模型 | 先启动 Ollama 或 LM Studio 的本地服务，确保有可用模型。点「使用 API Key」，选本地服务，再点「连接本地模型」，无需填写密钥。 |
| 没有订阅或密钥 | 点「使用免费模型」配置 OpenCode。模型在供应商的服务器上运行。 |

之后可在「设置 → 模型供应商」添加模型来源。点输入框旁的模型名即可切换。模型支持多个档位时，还能拖动「思考强度」滑块。遇到问题，可以从头像菜单点「问小猫」。

<p align="center">
  <img src="docs/assets/readme/models-zh.webp" alt="输入框旁的模型菜单中已选中 Codex 的 GPT-5.5，思考强度设为高。" width="620" />
</p>

## 用 Bot 处理日常工作

把周一到周日的订单量发给 Bot，让它画一张折线图。点图表标题，就能把图表固定到侧边栏。

<p align="center">
  <img src="docs/assets/readme/chart-zh.webp" alt="本周共 336 单，日均 48 单，周六最高，达到 84 单。" width="620" />
</p>

- **按项目安排 Bot**　每个 Bot 有自己的工作目录、指令、记忆和技能。在 Bot 列表点「+ → 新建 Bot → 从其他 AI 迁移」，可导入 ChatGPT 或 Claude 的历史记录。想让同一个 Bot 并行处理另一件事，点「新对话」。
- **把回复设为定时报告**　例如，连接日历后，让 Bot 汇总当天的会议。点「更多操作 → 设为定时任务」，核对数据来源、时间和版式。生成两份可对比的报告后，点「只看变化」查看差异。
- **让多个 Bot 分工**　点「新建 → 新建协作」，选择 2 到 6 个 Bot，指定一位指挥官。把需求发给指挥官，查看分工图，点「确认开工」后由指挥官分派任务。
- **把挂件放到桌面**　让 Bot 做一个能勾选、能记截止日期的待办挂件，拖到桌面上。把 Bot 列表缩为灵动岛，还能随时看到哪些事在等你处理。
- **处理文件和邮件**　在「资料空间」和 Bot 一起编辑文档和表格。还可以收发邮件、连接 GitHub 和 Notion，或通过 Telegram、Slack、Discord 和 Bot 聊天。
- **给 Bot 添加技能**　在「市场 → 技能」粘贴公开 GitHub 仓库中 Markdown 文件或含 `SKILL.md` 的目录链接，选择要添加技能的 Bot。应用只导入说明，不下载同目录下的脚本。
- **查看用量**　在「用量」里按 Bot 查看 Token 数，也可以导出 CSV。API 实际花费和订阅折算金额分开显示。
- **审阅代码**　在「设置 → 通用 → 高级设置」开启「开发者模式」，即可使用代码与终端面板、自定义 MCP 服务和 GitHub PR 审阅功能。

## 权限与隐私

交给 Bot 处理项目之前，先查看它的「权限和连接」。macOS 和 Linux 上新建的个人 Bot 默认拥有「完全」权限，可以访问项目目录之外的文件。引擎支持时，可以调为「工作区」或「只读」。点输入框旁的盾牌可设置「批准方式」。待审批的操作和待回答的问题都在「需要你」里。[各引擎的权限范围](docs/runners.md#access-tiers) · [安全模型](docs/security.md)

工作台在本机运行。使用远程模型时，供应商会收到提示词及随附的上下文。通过已连接的应用执行操作时，相关服务会收到对应请求。CLI 可能与终端共用登录状态，在一处退出登录会影响另一处。

GitHub 下载版和源码编译版不会向 Genmubot 发送使用统计。自动错误报告默认关闭，可在「设置 → 通用 → 高级设置」开启。「问小猫」起草的问题报告需你核对并点击「发送」才会发出。

<details>
<summary>联网请求与自建中转</summary>

- 尚未保存显示币种时，Genmubot 可根据 `genmubot.com/cdn-cgi/trace` 返回的地区码选择默认币种。汇率来自 `api.frankfurter.dev`。
- 应用会从 `registry.npmjs.org` 查询 CLI 版本。只有你主动选择安装时，才会运行供应商的安装程序。Claude Code 和 Codex 可以查询订阅剩余额度。
- 「用量」读取本机 CLI 记录来统计 Token。Genmubot 可下载 [LiteLLM 公开的模型数据](https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json)，用于估算成本和上下文上限。
- 直连查看另一台电脑的屏幕时，可能会使用 Cloudflare 和 Google 的 STUN 服务来寻找连接路径。

如需使用自建服务，在启动 Genmubot 前设置相应的环境变量。

| 服务 | 环境变量 | 默认地址 |
| --- | --- | --- |
| GitHub OAuth | `GENMUBOT_GITHUB_RELAY` | `https://github.genmubot.com` |
| Telegram 一键连接 | `GENMUBOT_TELEGRAM_RELAY` | `https://telegram.genmubot.com` |
| 崩溃与问题报告 | `GENMUBOT_REPORT_URL` | `https://report.genmubot.com` |

</details>

## 从源码编译

### 环境要求

安装 Git、Python 3.11 及以上版本、Rust 1.99 及以上稳定版和 C 编译器。原生客户端使用 [Rune 官方源码](https://github.com/anomalyco/rune)，版本固定在 [Cargo.toml](client-rune/Cargo.toml)，[适配补丁](client-rune/rune.patch)随项目维护。

- **macOS**　安装 Xcode 命令行工具。编译可选的[电脑操控辅助程序](helper/macos/build.sh)还需要带 Swift 6.2 或更高版本的 Xcode。
- **Windows**　安装 Visual Studio Build Tools，选中 MSVC 和 Windows SDK，并安装 Edge WebView2 运行时。
- **Debian 或 Ubuntu**　安装以下依赖。其中 Mesa 为无显示器环境下的 GPU 测试提供 Vulkan 软件实现。

```sh
sudo apt-get install build-essential lld libxkbcommon-dev libxkbcommon-x11-0 \
  libwayland-dev libx11-dev libxcb1-dev libdbus-1-dev libfontconfig1-dev \
  pkg-config mesa-vulkan-drivers
```

### 编译与启动

先编译服务端。桌面客户端会自动启动它。

```sh
git clone https://github.com/genmuon/genmubot.git
cd genmubot
python3 scripts/prepare-rune.py
cargo build --locked --manifest-path server/Cargo.toml --bins
cargo run --locked --manifest-path client-rune/Cargo.toml --bin GenmubotRune
```

默认应用数据目录为 `~/.genmubot-rune`，本地服务监听 `127.0.0.1:4438`。要分开存放开发版数据，把上面的最后一条命令换成下面这条，指定新的绝对路径和空闲端口。

```sh
cargo run --locked --manifest-path client-rune/Cargo.toml --bin GenmubotRune -- \
  --rune-home "$HOME/genmubot-dev" --rune-port 4500
```

换用独立目录后，CLI 仍会沿用本机登录状态。如需指定其他服务端程序，把 `GENMUBOT_SERVER` 设为该程序的绝对路径。

## 文档

桌面端支持 [15 种界面语言](shared/locales/)。下列文档为英文。

- **使用指南**　[Bot](docs/bot-workbench.md) · [模型与 CLI](docs/runners.md) · [历史记录迁移](docs/history.md) · [资料空间](docs/space.md) · [附件](docs/attachments.md) · [操作电脑](docs/computer-use.md)
- **扩展开发**　[连接器](docs/connectors.md) · [MCP](docs/mcp.md) · [挂件](docs/widgets.md) · [挂件示例](examples/widgets/README.md) · [API](docs/api.md)
- **产品与开发**　[产品原则](docs/PRODUCT.md) · [设计](docs/DESIGN.md) · [界面术语](docs/product-terms.md) · [动效](docs/motion.md) · [回归检查](docs/properties.md) · [桌面端测试](docs/verification.md)

本仓库提供开源个人版。官网签名版、团队服务和移动客户端单独分发。详见[各版本的功能范围](docs/open-core-architecture.md)。

## 参与贡献

使用问题和建议可以发到[讨论区](https://github.com/genmuon/genmubot/discussions)。提交 PR 前，参阅[贡献指南](CONTRIBUTING.md)中的本地检查步骤和贡献者许可协议，遵守[行为准则](CODE_OF_CONDUCT.md)。发现安全漏洞时，请按[安全政策](SECURITY.md)私下报告。

感谢 [Rune](https://github.com/anomalyco/rune) 提供原生界面框架、[yrs](https://github.com/y-crdt/y-crdt) 支持实时协作编辑，以及 [QuickJS](https://bellard.org/quickjs/) 和 [rquickjs](https://github.com/DelSkayn/rquickjs) 提供挂件沙箱。另见[供应商图标](client-rune/assets/provider-logos/README.md)和 [Emoji 数据](shared/emoji/README.md)的来源说明。

Copyright © 2026 GenmuTechnology Co., Ltd. · [GNU AGPL-3.0](LICENSE) · [商标声明](TRADEMARKS.md)
