# Contributing to Genmubot

Thank you for your interest in contributing to Genmubot!

## License & Contributor License Agreement (CLA)

Genmubot Personal Edition is open-sourced under **GNU AGPL-3.0** (see [LICENSE](LICENSE)). Widget and connector examples under `examples/` are additionally welcome for community reuse.

Because Genmubot follows an Open-Core model (AGPL-3.0 Personal Edition + proprietary Team/Enterprise Edition & Cloud Hosting), contributors are asked to agree to our **Contributor License Agreement (CLA)** when submitting Pull Requests. This allows your contributions to ship in both the open-source Personal Edition and the commercial Enterprise/Cloud editions while you retain full copyright to your work.

## What Makes a Great PR

High-impact community contributions we especially welcome:
- **New Connector Integrations & Connector Widgets**: Follow the built-in examples (GitHub, Notion, Google Calendar) and docs in `docs/connectors.md` and `docs/widgets.md`.
- **Widget Examples**: Share clean QuickJS widgets in `examples/widgets/`.
- **AI Migration Parsers**: Add import support for additional AI chat/memory exports in `server/src/upgrade/import_formats.rs`.
- **Bug Fixes, Performance & Accessibility**: Especially IME/CJK handling, HiDPI rendering, mail protocol edge cases (IMAP/SMTP/POP3), and cross-platform macOS/Windows/Linux fixes.
- **Translations**: Improve or add locales under `shared/locales/`.

Please open an issue or discussion **before** starting large architectural rewrites so we can align on scope and design.

## Local Development & Verification

Prerequisites: stable Rust **1.98+** (`edition = "2024"`), a system C compiler, Node.js 22+ (for `shared/server-errors.test.mjs`), and the platform packages listed in the [README](README.md#prerequisites). These are the commands CI runs (`.github/workflows/ci.yml`).

```sh
# Format check
cargo fmt --manifest-path widget/Cargo.toml -- --check
cargo fmt --manifest-path collab/Cargo.toml -- --check
cargo fmt --manifest-path client-core/Cargo.toml -- --check
cargo fmt --manifest-path server/Cargo.toml -- --check
cargo fmt --manifest-path client-rune/Cargo.toml -- --check

# Build & lint
cargo clippy --locked --manifest-path widget/Cargo.toml --all-targets -- -D warnings
cargo clippy --locked --manifest-path collab/Cargo.toml --all-targets -- -D warnings
cargo clippy --locked --manifest-path client-core/Cargo.toml --all-targets -- -D warnings
cargo clippy --locked --manifest-path server/Cargo.toml --all-targets -- -D warnings
cargo clippy --locked --manifest-path client-rune/Cargo.toml --all-targets -- -D warnings
cargo test --locked --manifest-path client-rune/Cargo.toml --lib
cargo test --locked --manifest-path client-rune/Cargo.toml --lib localization_tests -- --ignored --test-threads=1

# Run tests
cargo test --locked --manifest-path widget/Cargo.toml
cargo test --locked --manifest-path collab/Cargo.toml
cargo test --locked --manifest-path client-core/Cargo.toml
cargo test --locked --manifest-path server/Cargo.toml
node --test shared/server-errors.test.mjs
python3 scripts/bump.py --check
```

### macOS checks

Run `sh scripts/check-macos.sh` on a Mac with a GPU in a clean, reviewed checkout.
The script checks the commit before and after the run, uses a temporary home and
requires loopback port 4317 to be free. It includes the desktop rendering tests
and the separate localization suite. Do not connect a private Mac to public pull
requests as a self-hosted runner.

When the Rune revision changes, the Mac check also compares two local builds
against the merge base with `origin/main` (the parent on main). Set
`RUNE_COMPARE_BASE` to a reviewed commit for multi-commit upgrades or shallow
checkouts. To compare any two revisions, check out the candidate and run
`python3 scripts/compare-rune.py --base <commit> --csv <new-file>`.
The check alternates five measured pairs after warm-up. It flags metrics that
increase in every pair for review. Offscreen submission and synchronous readback
include the update time. Neither measures display refresh or server latency.

For packaging changes add `--packaging`. Install both Darwin Rust targets and
Xcode first. This also builds the Swift helper and checks both Rust binaries for
Apple silicon and Intel. Pull requests and manual previews use hosted Windows
and Linux runners. Release tags still build and verify both disk images and
all six Windows and Linux downloads before publishing.

## Guidelines

- **No unnecessary dependencies**: Reuse existing workspace crates whenever possible; justify any new crate in your PR description.
- **Keep server errors localized**: Every user-facing error returned by `server/` must be in Simplified Chinese with matching entries in `shared/locales/*.json` (verified by `node --test shared/server-errors.test.mjs`).
- **Keep PRs focused**: One logical fix or feature per PR with targeted unit tests proving behavior.
- **Respect trademarks**: See [TRADEMARKS.md](TRADEMARKS.md).
