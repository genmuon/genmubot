# Client core

The desktop client's HTTP transport, translations, preferences and owned backend lifecycle,
without a UI toolkit or embedded-browser dependency. Each device owns its identity and
connection process; workbench data and execution belong to its GenmuID primary server.

`Server::start(executable, port, home, log, failure_message)` starts only that executable,
sets its explicit home and port, and trusts readiness only from the child's stdout after
the backend has acquired its exclusive listener and data lock. It does not attach to an
existing listener. Keep it in an `Arc`; when `State::Ready(session)` appears, create
`Api::new(port, server.clone(), Some(session))` on a background worker. Complete the
desktop identity and primary-server handoff before calling `connect()`.
An API from a retired session refuses subsequent requests. `quit()` and the final drop may
wait for the owned child for up to five seconds, so perform shutdown off the UI thread.

HTTP requests bypass proxies, follow no redirects and never replay failed mutations.
Keep a draft's `Api::request_id()` until completion and send an explicit retry with that
same ID. No APIs here perform automatic retries. All blocking calls belong off the
rendering thread.

`Preferences::load(Some(home))` reads one owner+primary navigation scope from `.genmubot/app/desktop.json`, with the drafts and
what was typed in Space that the server does not have yet (`unsent`). Unknown keys are discarded. Workbench
settings use `Api::desktop_preferences()` and explicit partial patches on the primary;
local defaults must not overwrite that state. `None` selects an in-memory profile. Writes
replace the device file atomically; a failed write preserves its prior in-memory state.
Malformed or unreadable files are errors. Credentials and secret prompt input never enter it.

`Api::page()` accepts only backend HTML carrying its sandbox and referrer policies. A native
WebView host must preserve the returned headers, block privileged navigation and popups,
and never expose its desktop bridge to the resource. This crate does not supply a WebView.

This is an owned **desktop** backend transport. Loopback readiness is not a mobile
authentication mechanism.

Checks:

```sh
cargo fmt --manifest-path client-core/Cargo.toml --check
cargo test --manifest-path client-core/Cargo.toml --locked
cargo clippy --manifest-path client-core/Cargo.toml --locked --all-targets -- -D warnings
```

The transport tests use synthetic children, temporary homes and random loopback ports.
They do not launch a real Genmubot service or access provider accounts.
