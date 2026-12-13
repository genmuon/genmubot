<div align="center">

<img src="client-rune/assets/icon-192.png" alt="Genmubot" width="76" height="76" />

# Genmubot

**オープンソースのマルチエンジン AI Bot ワークベンチ — Rust & [Rune](https://github.com/anomalyco/rune) 製ネイティブ、ローカルファースト、いつでも手元に**

[公式サイト](https://genmubot.com) · [ダウンロード](https://github.com/genmuon/genmubot/releases/latest) · [English](README.md) · [简体中文](README.zh-CN.md) · [アーキテクチャ](docs/open-core-architecture.md) · [ウィジェット](docs/widgets.md) · [コネクタ](docs/connectors.md) · [コントリビュート](CONTRIBUTING.md) · [セキュリティ](SECURITY.md)

[![License: AGPL-3.0](https://img.shields.io/badge/License-AGPL--3.0-blue.svg)](LICENSE)
[![Built with Rune](https://img.shields.io/badge/UI-Rune%20(Rust)-orange.svg)](https://github.com/anomalyco/rune)
[![CI](https://github.com/genmuon/genmubot/actions/workflows/ci.yml/badge.svg)](https://github.com/genmuon/genmubot/actions/workflows/ci.yml)

<br />

<img src="docs/assets/readme/hero-en.webp" alt="Genmubot — GitHub PR ウィジェットとダイナミックアイランドを備えた Rust ネイティブのマルチエンジン AI ワークベンチ" width="100%" />

</div>

<br />

Genmubot は、すでにお持ちの AI サブスクリプションと API キー（**Claude Code**、**Codex**、**Grok Build**、**Antigravity**、**OpenCode**、および **OpenAI / Anthropic / Gemini の API キー**）を、Rust 製のネイティブデスクトップ環境にまとめます（サーバーと、[Rune](https://github.com/anomalyco/rune) で作った macOS / Windows / Linux 向けネイティブクライアント）。長く動かす Bot に、永続メモリー、スキル、定期タスク、サンドボックス化されたネイティブウィジェット、人と Bot が同時に編集できるドキュメントと表、人による明示的な承認を持たせられます。Electron は使わず、個人版は GenmuID なしで使えます。

## 個人版をダウンロード

[GitHub Releases](https://github.com/genmuon/genmubot/releases/latest) の **Assets** からお使いの環境に合うファイルを選んでください。古いリリースにはソースコードしかない場合があります。アプリを開くとローカルサーバーも起動します。**GenmuID も Rust のインストールも不要です。** モデルの利用には各プロバイダーの認証が必要です。ログイン済みの CLI や API キーを使えます。

| 環境 | ファイル | 起動方法 |
| --- | --- | --- |
| macOS 14 以降 · Apple シリコン | `Genmubot-Personal-macos-arm64.dmg` | **Genmubot Personal** を「アプリケーション」にドラッグして開きます。 |
| macOS 14 以降 · Intel | `Genmubot-Personal-macos-x64.dmg` | **Genmubot Personal** を「アプリケーション」にドラッグして開きます。 |
| Windows x64 | `Genmubot-Personal-windows-x64.exe` | 現在のユーザー用にインストールし、スタートメニューから **Genmubot Personal** を開きます。Edge WebView2 ランタイムが必要です。 |
| Linux x64 · Ubuntu 22.04 または互換環境 | `Genmubot-Personal-linux-x64.deb` | パッケージマネージャーでインストールし、**Genmubot Personal** を起動します。 |
| Linux ARM64 · Ubuntu 22.04 または互換環境 | `Genmubot-Personal-linux-arm64.deb` | パッケージマネージャーでインストールし、**Genmubot Personal** を起動します。 |

インストールせずに使う場合、Windows では `Genmubot-Personal-windows-x64.zip` をすべて展開して `GenmubotRune.exe` を開きます。Linux では `Genmubot-Personal-linux-x64.tar.gz` または `Genmubot-Personal-linux-arm64.tar.gz` を展開し、そのフォルダーで `./GenmubotRune` を実行します。同じ場所にある `bin` フォルダーも必要です。

ダウンロードしたファイルの SHA-256 を同じリリースの `SHA256SUMS` と照合してください。macOS 版はアドホック署名のみで Apple の公証を受けていません。Windows 版と Linux 版は未署名です。OS が警告を表示したり、起動をブロックしたりすることがあります。

ほかのエディションは先に終了してください。既定では `~/.genmubot-rune` とポート 4438 を共有します。データを分けるには、`--rune-home` に別のフォルダーの絶対パス、`--rune-port` に未使用のポートを指定します。

## 画面で見る

<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/assets/readme/card-island-en.webp" alt="ダイナミックアイランド — アプリを離れずに選択肢を選び、操作を承認" width="100%" />
    </td>
    <td width="50%" align="center">
      <img src="docs/assets/readme/card-widgets-en.webp" alt="サンドボックス化された QuickJS ネイティブウィジェットと、内蔵の IMAP/POP3 メールクライアント" width="100%" />
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/assets/readme/card-space-en.webp" alt="人と Bot が CRDT で共同編集するドキュメントと表" width="100%" />
    </td>
    <td width="50%" align="center">
      <img src="docs/assets/readme/card-connectors-en.webp" alt="コネクタ、MCP、他の AI からの移行" width="100%" />
    </td>
  </tr>
</table>

## 主な機能

- **Rust & [Rune](https://github.com/anomalyco/rune) ネイティブデスクトップ UI（`client-rune/`）** — [Rune](https://github.com/anomalyco/rune) で構築した GPU アクセラレーション対応の macOS / Windows / Linux ネイティブクライアント。Electron の肥大化がなく、リキッドガラス描画とスプリングアニメーションを低メモリで動かします。（macOS / Windows では HTML メールやドキュメントのプレビュー時のみ OS 標準の WebView をオンデマンドで使用します。Linux では外部アプリで開きます。）
- **マルチエンジンの Bot ワークベンチ** — Codex、Claude Code、OpenCode、Antigravity、Grok Build、または内蔵の HTTP API 直結ブリッジ（OpenAI、Anthropic、Google Gemini）で、長く動く Bot を実行します。セッションの再開、実行中の軌道修正、Bot ごとの専用ワークスペース、永続する `MEMORY.md`、`skills/`、定期タスク、全体検索に対応しています。
- **操作できるダイナミックアイランドと段階的な権限・承認** — ローカルファーストの個人用ワークベンチとして、Bot ごとにアクセス段階（`読み取り専用` / `ワークスペース` / `フルアクセス`）を設定できます（macOS / Linux で新規作成した自分の Bot は既定でフルアクセス、ストアから導入した Bot はコネクタなしのワークスペースで開始します）。Bot からの質問（`ask_user`）やコネクタ操作の承認は画面上部で行え、SSH デプロイ・メール送信・パソコン操作・破壊的な GitHub 書き込みはメインウィンドウで確認します。詳しくは [docs/security.md](docs/security.md) を参照してください。
- **他の AI からの移行** — ChatGPT、Claude、Gemini、DeepSeek、ローカルの CLI ツールから、「新しい Bot を作成 → 他の AI から移行」で移行できます。
  1. **記憶を貼る**（どの AI からでも文脈を要約させるエクスポート用プロンプトを、ワンクリックでコピー）
  2. **ファイルを読み込む**（ChatGPT と Claude の公式 `.zip` / `conversations.json` / `memories.json`、`CLAUDE.md`、`AGENTS.md`、`.cursorrules`、オープンな移行用 JSON）
  3. **ローカル CLI**（Codex と Claude Code の JSONL 記録を読み取り専用で解析し、シークレットを自動で検出して伏せます）
- **人と Bot が共同編集するスペース（`collab/`）** — ローカルの Markdown ドキュメント、構造化された表、スプレッドシートを CRDT（`yrs`）で扱うので、あなたと Bot が同じ文書を同時に編集しても互いの変更を上書きしません。
- **サンドボックス化された QuickJS ネイティブウィジェット（`widget/`）** — Bot が、ダッシュボード、トラッカー、PR レビュー、カレンダー、ボードゲームなどの操作できるネイティブウィジェットを作ります。DOM も `fetch` もない厳格な QuickJS サンドボックスで動き、データやネットワークへのアクセスには明示的な承認が必要です。公式のコネクタ用ウィジェットと、[9 種類のボードゲームのサンプル](examples/widgets/README.md)が付属します。
- **コネクタと MCP** — GitHub、GitLab、Notion、Linear、Jira、Slack、Figma、Stripe、Supabase、Vercel、Gmail、Google Drive、Google Calendar、1Password、独自の MCP サーバー（HTTPS / Stdio）に接続でき、Bot ごとの権限範囲と書き込み承認カードで制御できます。
- **内蔵メールクライアント** — IMAP、SMTP、**POP3**、Gmail / Microsoft の OAuth にネイティブ対応しています。
- **個人用メッセージチャンネル** — Telegram、Discord、Slack から Bot と話せます。公開ポートを開ける必要はありません。
- **ローカルのパソコン操作と仮想ブラウザ** — 承認した Bot に、アプリごとの同意のもとでローカルのデスクトップアプリやサンドボックス化されたブラウザを見て操作させられます。
- **無料の Bot ストア** — 「ストア › アシスタント」で Bot を無料で公開し、インストールできます。パッケージに入るのは Bot の指示、スキル、定期タスク、ウィジェットだけで、オーナーの認証情報や CLI の設定は入りません。インストール前に署名を検証します。ソースからビルドした場合は自分のマシン上のローカルストアを使います。共有のストアを使うには `GENMUBOT_MARKET_URL` を設定してください。

## オープンコアのエディション

Genmubot はオープンコアモデルを採用しています。

- **個人版（このリポジトリ、GNU AGPL-3.0）** — 自分のマシンで動かす完全なワークベンチです。ローカルの **Bot、グループ、ウィジェットの数に制限はなく**、GitHub 配布版でもソースからビルドした場合でも **GenmuID は不要**です。
- **公式デスクトップパッケージ、クラウドリレー／ホスティング、企業向けチーム版** — GenmuID にログインして使う署名済みの macOS / Windows / Linux インストーラー、任意のサポータープラン、複数デバイス向けのクラウドリレーとマネージドクラウドホスティング、プロプライエタリのチーム／エンタープライズ版（複数ユーザーの RBAC、会社の共有スペース、承認ワークフロー、Feishu チャンネル、ERP モジュール）は、オープンソース開発を継続的に支えるために別途メンテナンスしています。

モジュールの正確な境界は [docs/open-core-architecture.md](docs/open-core-architecture.md) を参照してください。

## プライバシーとネットワーク通信

- **テレメトリ**：GitHub 配布版もソースからビルドした版も、オプトインしない限りクラッシュレポートも利用統計も送信**しません**（「設定 → 一般」でオンにできます）。公式の署名付きインストーラーはどちらも既定でオンですが、EU/EEA、英国、スイス、およびシステムが地域を示さない場合は先に確認します。いずれも「設定 → 一般」でオフにできます。利用統計は日ごとの匿名カウント（ページ、操作の種類、エンジン名・モデル名、外観設定）のみで、チャット、ファイル名、リンク、アカウントは含みません。ネコのアシスタントが下書きする問題レポート（`report_problem`）は、承認カードであなたが「送信」を押したときだけ送られます。
- **自動で取得するメタデータ（利便性のため）**：
  - `https://genmubot.com/cdn-cgi/trace` — 初回起動時、表示通貨が未設定のときに 1 回だけ国コードを参照し、既定の表示通貨（USD / JPY / CNY）を推定します。ほかには何も送らず、通貨を設定した後は参照しません。
  - `https://api.frankfurter.dev` — 公開為替レートを最大 24 時間に 1 回取得します。
  - `https://registry.npmjs.org` — ローカルに Claude Code / Codex / OpenCode CLI が入っている場合、最大 6 時間に 1 回だけ最新バージョンを確認します（自動更新は行いません）。
  - `https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json` — 利用量表示時に公開モデル価格表を最大 24 時間に 1 回取得します。
  - `stun.cloudflare.com:3478`、`stun.l.google.com:19302`、`stun1.l.google.com:19302` — 自分の別のコンピューターの画面を直接表示しているときだけ、映像の P2P 経路を探すために STUN を問い合わせます。
- **ローカル CLI プロファイルの共有と手動インストール**：Genmubot は公式 CLI（`claude`、`codex` など）を通常の OS ログインのまま無改変で起動します（macOS では Claude Code がターミナルと同じログインを使えるよう `~/Library/Keychains` を独立プロファイルへシンボリックリンクしますが、トークン自体の読み取り・複製は行いません）。またローカル利用量の集計に `~/.claude` / `~/.codex` のメタデータを参照し、各ベンダーの公式インストールスクリプトは「設定 → モデルプロバイダー」で手動クリックしたときのみ実行します（詳細は [docs/runners.md](docs/runners.md)・[docs/security.md](docs/security.md) を参照）。
- **任意のリレー（該当機能を使う場合のみ、環境変数で差し替え可能）**：OAuth のクライアントシークレットはオープンソースのバイナリに埋め込めないため、GitHub のワンクリック OAuth と Telegram Bot の取得は、既定で任意の公式リレーを使います。どのエンドポイントも、環境変数で自前のリレーに差し替えられます。
  - `GENMUBOT_GITHUB_RELAY`（既定 `https://github.genmubot.com`）
  - `GENMUBOT_TELEGRAM_RELAY`（既定 `https://telegram.genmubot.com`）
  - `GENMUBOT_REPORT_URL`（既定 `https://report.genmubot.com`）

## ソースからビルドする

### 必要なもの
- Rust の stable ツールチェーン **1.98 以上**（`rustup` / `cargo`、`client-rune` は Rust `edition = "2024"` を使用）およびシステム C コンパイラ（`gcc` / `clang` / MSVC）
- macOS、Linux、または Windows
- **macOS**：任意のパソコン操作ヘルパー（`helper/macos/build.sh`）をビルドする場合は Xcode（Swift 6.2 以上）
- **Debian / Ubuntu**：`sudo apt-get install build-essential lld libxkbcommon-dev libwayland-dev libx11-dev libxcb1-dev libdbus-1-dev libfontconfig1-dev pkg-config mesa-vulkan-drivers`（ヘッドレス GPU テストに `mesa-vulkan-drivers` が必要です）
- **Windows**：Visual Studio Build Tools（MSVC + Windows SDK の `rc.exe`）および Microsoft Edge WebView2 ランタイム（Windows 11 標準搭載）

### ビルドと起動

```sh
git clone https://github.com/genmuon/genmubot.git
cd genmubot

# サーバーをビルドします。デスクトップクライアントがこのバイナリ（target/debug/genmubot）を自分で起動します。
cargo build --locked --manifest-path server/Cargo.toml --bins

# デスクトップクライアントをビルドして開きます
cargo run --locked --manifest-path client-rune/Cargo.toml --bin GenmubotRune
```

クライアントはデータを `~/.genmubot-rune` に置き、起動したサーバーは `127.0.0.1:4438` で待ち受けます。公式デスクトップアプリも同じフォルダーとポートを使います。公式アプリをインストール済みの場合や、開発用のデータを分けたい場合は、ソース版に専用のものを指定してください。

```sh
cargo run --locked --manifest-path client-rune/Cargo.toml --bin GenmubotRune -- \
  --rune-home "$HOME/genmubot-dev" --rune-port 4500
```

別の場所にあるサーバーのバイナリ（リリースビルドなど）を起動するには、`GENMUBOT_SERVER` を設定します。

クライアントは [genmuon/rune](https://github.com/genmuon/rune) を使ってビルドします。これは Genmubot がメンテナンスする [Rune](https://github.com/anomalyco/rune) のフォークで、使うコミットは `client-rune/Cargo.toml` で固定しています。

### チェック

CI が実行するフォーマット、lint、テストのコマンドは [CONTRIBUTING.md](CONTRIBUTING.md#local-development--verification) にまとめています。

## ドキュメント

- [オープンコアのアーキテクチャ](docs/open-core-architecture.md)
- [Bot ワークベンチ](docs/bot-workbench.md) · [ランナー](docs/runners.md)
- [他の AI からの移行とローカル CLI の履歴](docs/history.md)
- [スペース（ドキュメントと表）](docs/space.md) · [添付ファイル](docs/attachments.md)
- [ウィジェット](docs/widgets.md) · [ウィジェットのサンプル](examples/widgets/README.md)
- [コネクタ](docs/connectors.md) · [MCP ブリッジ](docs/mcp.md)
- [パソコン操作](docs/computer-use.md) · [セキュリティ](docs/security.md) · [API](docs/api.md)

## コントリビュート、セキュリティ、ライセンス

- **コントリビュート**：新しいコネクタ、ウィジェットのサンプル、AI 移行用パーサー、バグ修正、翻訳の PR を歓迎します。[CONTRIBUTING.md](CONTRIBUTING.md) をお読みください（CLA の説明を含みます）。
- **セキュリティ**：脆弱性は [SECURITY.md](SECURITY.md) に従って非公開で報告してください。
- **ライセンス**：Copyright © 2026 GenmuTechnology Co., Ltd.。GNU Affero General Public License v3.0 で公開しています（[LICENSE](LICENSE)）。
- **行動規範**：参加するすべての人は [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) に従います。
- **商標**：「Genmubot」とそのロゴは商標です。[TRADEMARKS.md](TRADEMARKS.md) を参照してください。
