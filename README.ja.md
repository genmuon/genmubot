<div align="center">

<img src="client-rune/assets/icon-tile.png" alt="Genmubot" width="112" height="112" />

# Genmubot

**プロジェクトの進捗を覚えている AI Bot と、デスクトップで作業を分担できます。**

お使いの AI サブスクリプションや API キーのほか、ローカルモデルも利用できます。<br />オープンソースの個人版は macOS、Windows、Linux で動作し、GenmuID の登録は不要です。

[ソースコード (ZIP)](https://github.com/genmuon/genmubot/archive/refs/heads/main.zip) · [使い方](#クイックスタート) · [ビルド](#ソースからビルドする) · [資料](#ドキュメント) · [公式サイト](https://genmubot.com)

[![AGPL-3.0](https://img.shields.io/badge/License-AGPL--3.0-blue.svg)](LICENSE) [![CI](https://github.com/genmuon/genmubot/actions/workflows/ci.yml/badge.svg)](https://github.com/genmuon/genmubot/actions/workflows/ci.yml)

[English](README.md) · [简体中文](README.zh-CN.md) · **日本語**

<a href="docs/assets/readme/hero-ja.webp">
  <picture>
    <source media="(max-width: 640px)" srcset="docs/assets/readme/compact-ja.webp" />
    <img src="docs/assets/readme/hero-ja.webp" alt="5 体の Bot がリリース準備を分担。テストと更新情報の作成を並行して進め、最後にまとめて確認します。" width="100%" />
  </picture>
</a>

</div>

## クイックスタート

1. **Genmubot Personal** を開き、言語を選びます。Genmubot がこのパソコンでログイン済みのコマンドラインツール（CLI）を探します。
2. 「モデルを接続」が表示されたら、[接続方法を選びます](#モデルを接続)。
3. 「メイン Bot」を設定します。Windows では、現在のユーザーがアクセスできるすべてのファイルの読み書きを、この Bot に許可する必要があります。
4. 「完了」を押して、星印の付いた Bot に次のメッセージを送ります。

> この会議メモを、作業・担当者・期限の 3 列の表にしてください。水曜日に田中さんが初稿を提出し、金曜日に佐藤さんが内容を確認します。

返信には作業が 2 行に分かれて表示されます。返信の下の「その他の操作 → スペースに保存」を選ぶと、あとから編集できます。

### モデルを接続

| 利用するもの | 手順 |
| --- | --- |
| AI サブスクリプション | 「自分の AI サブスクリプションを使う」を選び、Codex、Claude Code、Grok Build、Antigravity のいずれかにログインします。 |
| API キー | 「API キーを使う」で OpenAI や Anthropic などのプロバイダを選び、キーを入力します。Gemini を使う場合は Google を選び、Google AI Studio のキーを入力します。 |
| ローカルモデル | Ollama または LM Studio のローカルサーバーを起動し、モデルを使える状態にします。「API キーを使う」でローカルサービスを選び、「ローカルモデルに接続」を押します。キーは不要です。 |
| 無料モデル | 「無料モデルを使う」で OpenCode を設定します。サブスクリプションやキーは不要です。モデルは提供元のサーバーで動作します。 |

あとから「設定 → モデルプロバイダ」で接続先を追加できます。入力欄の横にあるモデル名を押すと、別のモデルに切り替わります。「思考の強さ」を調整できるモデルではスライダーが表示されます。困ったときはアバターのメニューから「ネコに聞く」を選んでください。

<p align="center">
  <img src="docs/assets/readme/models-ja.webp" alt="入力欄の横のメニューで Codex の GPT-5.5 を選び、思考の強さを「高」に設定した画面。" width="620" />
</p>

## Bot に仕事を頼む

月曜から日曜までの注文数を Bot に送って、折れ線グラフの作成を頼みます。グラフのタイトルを押すと、サイドバーに固定できます。

<p align="center">
  <img src="docs/assets/readme/chart-ja.webp" alt="今週の注文は合計 336 件、1 日平均 48 件。最も多かったのは土曜の 84 件です。" width="620" />
</p>

- **プロジェクトごとに Bot を作る**　Bot ごとに作業フォルダー、指示、メモリー、スキルを管理できます。Bot 一覧で「+ → Bot を作成 → 他の AI から移行」を選ぶと、ChatGPT や Claude の履歴を取り込めます。同じ Bot に並行して別の仕事を頼むには「新しい会話」を選びます。
- **返信を定期レポートにする**　カレンダーを接続し、今日の会議をまとめてもらいます。「その他の操作 → 定期タスクにする」で参照先、時刻、書式を確認します。比較できるレポートが 2 件そろったら、「変更のみ」で違いを確認できます。
- **複数の Bot で分担する**　「新規 → 新しい共同作業」で 2〜6 体の Bot を選び、指揮役を決めます。指揮役に依頼を送り、分担図を確認して「確認して開始」を押します。
- **デスクトップにウィジェットを置く**　期限とチェック欄のあるタスクリストを Bot に作ってもらい、デスクトップにドラッグします。Bot 一覧をダイナミックアイランドに縮小すると、返事を待っている Bot がわかります。
- **ファイルやアプリを使う**　「スペース」で Bot と一緒に文書や表を編集できます。メールの送受信、GitHub や Notion との連携、Telegram、Slack、Discord での Bot との会話にも対応しています。
- **Bot にスキルを追加する**　「ストア → スキル」に、GitHub の公開リポジトリ内の Markdown ファイルか、`SKILL.md` があるフォルダーのリンクを貼り付け、追加先の Bot を選びます。同じフォルダー内のスクリプトはダウンロードしません。
- **使用量を確認する**　「使用量」で Bot ごとのトークン数を確認し、CSV に書き出せます。API の利用額とサブスクリプション利用分の換算額は別々に表示されます。
- **コードをレビューする**　「設定 → 一般 → 詳細設定」で「開発者モード」を有効にすると、コードとターミナルのパネル、カスタム MCP サーバー、GitHub のプルリクエストのレビューが使えます。

## 権限とプライバシー

作業を頼む前に、Bot の「権限と接続」を確認してください。macOS と Linux では、新しい個人 Bot の権限は既定で「フル」です。プロジェクトフォルダーの外にもアクセスできます。対応するエンジンでは「ワークスペース」や「読み取り専用」に変更できます。入力欄の横の盾のアイコンで「承認方法」を設定します。承認や回答を待っている項目は「あなた待ち」に表示されます。[エンジン別の権限](docs/runners.md#access-tiers) · [セキュリティモデル](docs/security.md)

ワークベンチは手元のパソコンで動作します。外部のモデルにはプロンプトと、それに添えた情報が送られます。連携先のアプリで操作すると、そのサービスにリクエストが届きます。CLI がターミナルとログイン状態を共有している場合、片方でログアウトすると両方に反映されます。

GitHub 配布版とソースからビルドした個人版は、利用統計を Genmubot に送信しません。エラーレポートの自動送信は既定でオフです。「設定 → 一般 → 詳細設定」で有効にできます。「ネコに聞く」で作成した問題報告は、内容を確認して「送信」を押したときにだけ送られます。

<details>
<summary>ネットワーク通信と独自の中継サーバー</summary>

- 表示通貨が未設定の場合は、`genmubot.com/cdn-cgi/trace` が返す国コードを使って初期値を選びます。為替レートは `api.frankfurter.dev` から取得します。
- CLI のバージョンは `registry.npmjs.org` で確認します。提供元のインストーラーはユーザーがインストールを選んだときだけ実行します。Claude Code と Codex はサブスクリプションの残り利用枠を照会する場合があります。
- 「使用量」では端末内の CLI 履歴からトークン数を集計します。料金やコンテキストの上限を見積もるため、[LiteLLM の公開モデルデータ](https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json)を取得することがあります。
- 別のパソコンの画面に直接接続する際、経路の探索に Cloudflare と Google の STUN サービスを使う場合があります。

独自のサーバーを使う場合は、Genmubot の起動前に対応する環境変数を設定します。

| サービス | 環境変数 | 既定の接続先 |
| --- | --- | --- |
| GitHub OAuth | `GENMUBOT_GITHUB_RELAY` | `https://github.genmubot.com` |
| Telegram 連携 | `GENMUBOT_TELEGRAM_RELAY` | `https://telegram.genmubot.com` |
| クラッシュと問題の報告 | `GENMUBOT_REPORT_URL` | `https://report.genmubot.com` |

</details>

## ソースからビルドする

### 必要なもの

Git、Python 3.11 以降、Rust 1.99 以降の安定版、C コンパイラを用意します。デスクトップ版では [Rune の公式ソース](https://github.com/anomalyco/rune) のコミットを [Cargo.toml](client-rune/Cargo.toml) で固定し、[パッチ](client-rune/rune.patch)を適用します。

- **macOS**　Xcode Command Line Tools をインストールします。任意の[コンピュータ操作用ヘルパー](helper/macos/build.sh)をビルドする場合は Swift 6.2 以降を含む Xcode が必要です。
- **Windows**　Visual Studio Build Tools で MSVC と Windows SDK を選択し、Edge WebView2 ランタイムもインストールします。
- **Debian または Ubuntu**　以下のパッケージをインストールします。ヘッドレス環境での GPU テストには Mesa のソフトウェア Vulkan を使います。

```sh
sudo apt-get install build-essential lld libxkbcommon-dev libxkbcommon-x11-0 \
  libwayland-dev libx11-dev libxcb1-dev libdbus-1-dev libfontconfig1-dev \
  pkg-config mesa-vulkan-drivers
```

### ビルドと起動

サーバーを先にビルドします。クライアントを開くと、サーバーが自動で起動します。

```sh
git clone https://github.com/genmuon/genmubot.git
cd genmubot
python3 scripts/prepare-rune.py
cargo build --locked --manifest-path server/Cargo.toml --bins
cargo run --locked --manifest-path client-rune/Cargo.toml --bin GenmubotRune
```

既定のデータフォルダーは `~/.genmubot-rune`、接続先は `127.0.0.1:4438` です。開発用のデータを分ける場合は、上の最後のコマンドを次のコマンドに置き換えます。新しいフォルダーの絶対パスと空きポートを指定してください。

```sh
cargo run --locked --manifest-path client-rune/Cargo.toml --bin GenmubotRune -- \
  --rune-home "$HOME/genmubot-dev" --rune-port 4500
```

別のフォルダーを指定しても、CLI はこのパソコンのログイン状態を使います。別のサーバーを起動するには、実行ファイルの絶対パスを `GENMUBOT_SERVER` に設定します。

## ドキュメント

デスクトップアプリは [15 言語](shared/locales/) に対応しています。以下のガイドは英語です。

- **使い方**　[Bot](docs/bot-workbench.md) · [モデルと CLI](docs/runners.md) · [履歴の移行](docs/history.md) · [スペース](docs/space.md) · [添付ファイル](docs/attachments.md) · [コンピュータの操作](docs/computer-use.md)
- **機能の拡張**　[コネクター](docs/connectors.md) · [MCP](docs/mcp.md) · [ウィジェット](docs/widgets.md) · [サンプル](examples/widgets/README.md) · [API](docs/api.md)
- **設計と開発**　[製品方針](docs/PRODUCT.md) · [デザイン](docs/DESIGN.md) · [画面用語](docs/product-terms.md) · [モーション](docs/motion.md) · [回帰テスト](docs/properties.md) · [デスクトップのテスト](docs/verification.md)

このリポジトリではオープンソースの個人版を公開しています。公式サイトの署名済みパッケージ、チーム向けサービス、モバイルアプリは別途提供しています。[各エディションの違い](docs/open-core-architecture.md)

## 開発に参加する

質問や提案は[ディスカッション](https://github.com/genmuon/genmubot/discussions)へどうぞ。プルリクエストを作る前に、[貢献ガイド](CONTRIBUTING.md)でローカルでの確認手順と貢献者ライセンス契約をご確認ください。[行動規範](CODE_OF_CONDUCT.md)を守り、脆弱性は[セキュリティポリシー](SECURITY.md)に従って非公開でご報告ください。

ネイティブ UI には [Rune](https://github.com/anomalyco/rune)、共同編集には [yrs](https://github.com/y-crdt/y-crdt)、ウィジェットのサンドボックスには [QuickJS](https://bellard.org/quickjs/) と [rquickjs](https://github.com/DelSkayn/rquickjs) を使用しています。[プロバイダのロゴ](client-rune/assets/provider-logos/README.md)と[絵文字データ](shared/emoji/README.md)の出典もご覧ください。

Copyright © 2026 GenmuTechnology Co., Ltd. · [GNU AGPL-3.0](LICENSE) · [商標](TRADEMARKS.md)
