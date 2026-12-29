# Rune client

The Rune client is the only workbench. Its fonts, robot drawings and translations are
bundled locally. The Rust server, database and execution APIs remain the backend.

## Build and inspect

```sh
python3 scripts/prepare-rune.py
cargo build --locked --manifest-path server/Cargo.toml --bins
cargo test --manifest-path client-core/Cargo.toml --locked
cargo test --manifest-path client-rune/Cargo.toml --locked
cargo build --manifest-path client-rune/Cargo.toml --locked

# Synthetic scenes require `--features fixtures` and run without any backend, accounts or network requests.
cargo build --manifest-path client-rune/Cargo.toml --locked --features fixtures
client-rune/target/debug/GenmubotRune --scene chat --snap chat.png --size 1180x800
client-rune/target/debug/GenmubotRune --scene long-chat --snap long-chat.png
client-rune/target/debug/GenmubotRune --scene reply-form --snap reply-form.png --size 390x844
```

To compare desktop CPU frame times, run the following on an idle machine.
Omit `GENMUBOT_BENCH_SCENES` to cover all the registered scenes and stress cases.

```sh
GENMUBOT_BENCH_SCENES=chat,loaded-chat,code-chat,team-roster,folder-500,pulls-200,board-games \
  cargo test --manifest-path client-rune/Cargo.toml --locked --release --lib desktop_frame_budget -- --ignored --test-threads=1 --nocapture
```

Each scene warms up for 12 updates at 1920 × 1080 points and 2× scale. The next
120 updates alternate adding and removing a character in composer state to
force UI work. Each `frame` row reports the scene, mounted elements, median,
p95, p99 and maximum time in milliseconds, and the count over 8.33 ms.
Compare repeated runs on the same machine and build profile. These timings
end before GPU submission. Measure actual presentation intervals separately
in a native window during continuous interaction.

Ordinary launch uses the new `~/.genmubot-rune` profile and loopback port 4438.
Tests can select an absolute `GENMUBOT_RUNE_HOME` and a separate `GENMUBOT_PORT`.
The client rejects the old installed home/data directory, linked data files,
and the standard service ports. The backend must be the exact executable specified
by `GENMUBOT_SERVER`, or the local server build. No existing listener is adopted.
The managed `~/.genmubot-rune-2` and later numbered profiles can only be opened through
account switching in the app. External custom profiles remain available for tests.

Settings › 通用 › 添加账号 signs a second account in beside the first, and 切换 moves the window
between them (`src/desktop/accounts.rs`). Each account keeps its own profile and backend:
`~/.genmubot-rune-2` on the port after the first's, then `-3` and so on. Every signed-in
account's backend runs for as long as the app does, whichever one the window is on.
The startup page also offers the other accounts, so a failed startup can return to one
that is running.

To run the whole app with its own server in an isolated profile ([verify steps](../docs/verification.md)):

```sh
python3 client-rune/tests/native-fixture.py \
  --client client-rune/target/debug/GenmubotRune \
  --server target/debug/genmubot \
  --directory /absolute/path/to/new-rune-fixture --port 4429
```

The launcher passes on no credential environment variables, and an installed provider CLI
starts there with an empty home, signed out. Its directory must be new or previously marked
by the launcher. The account service and the model are local stand-ins, so this does not
prove account login or real-provider compatibility.

## Interface rules

Read [the design rules](../docs/DESIGN.md) before changing a screen.

## Assets

Robot path assets are in `assets/art/`; the bundled fonts and their OFL license are in
`assets/fonts/`.

The client needs no website sources to build. What it shares with the website lives in `shared/`:
the translations (`shared/locales`), the emoji catalog (`shared/emoji`) and the file
readers (`shared/officeRead.ts`, `slideRead.ts`, `oldOffice.ts` and `webRead.ts`). Its icons are in `assets/`. The npm packages here are
only for the document viewer and its browser test:

```sh
npm --prefix client-rune ci --ignore-scripts
npm --prefix client-rune run build:documents   # assets/documents/viewer.js, pdf.js and pdf.cmaps.json
```
