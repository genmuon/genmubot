# Testing the desktop client

Use a temporary profile and an unused port. The desktop renderer needs a GPU. The local server may check public version numbers.

## 1. Build

```sh
python3 scripts/prepare-rune.py
WORK=$(mktemp -d)
cargo build --locked --manifest-path client-rune/Cargo.toml --features fixtures
cargo build --locked --manifest-path server/Cargo.toml --bin genmubot
CLIENT=client-rune/target/debug/GenmubotRune SERVER=target/debug/genmubot
# With CARGO_TARGET_DIR set, both are in $CARGO_TARGET_DIR/debug instead.
```

## 2. The screen, without a window

A scene is one screen with made-up data. `$CLIENT --list-scenes` names them all.

```sh
mkdir "$WORK/home"
HOME="$WORK/home" $CLIENT --scene chat --snap "$WORK/wide.png" --size 1180x800
HOME="$WORK/home" $CLIENT --scene chat --snap "$WORK/narrow.png" --size 480x800
```

Press and type with a script. `key` is an element's key, `t` is seconds, `--at` is when the
picture is taken. `--tree OUT.json` lists every key with its role and label.

```sh
echo '[{"t":0.2,"key":"input"},{"t":0.5,"type":"type","text":"hello"},{"t":1,"key":"composer-plus"}]' > "$WORK/steps.json"
HOME="$WORK/home" $CLIENT --scene chat --script "$WORK/steps.json" --at 1.8 --snap "$WORK/pressed.png"
```

`GENMUBOT_SCENE_LANGUAGE=en` changes the language, `--theme light` the appearance. If no scene
shows the change, add one in `client-rune/src/fixtures.rs` and list it in `app_spec.rs`.

## 3. The whole app, with its own server

For anything that is saved, sent, or crosses from client to server. The window stays in the
background. Pick a free port. The socket path must be short (about 100 characters).

```sh
python3 client-rune/tests/native-fixture.py --client "$CLIENT" --server "$SERVER" \
  --directory "$WORK/app" --port 4429 --client-arg=--inspect-background \
  --client-arg=--inspect-socket --client-arg="$WORK/s" > "$WORK/app.log" 2>&1 &
until [ -S "$WORK/s" ]; do sleep 0.5; done
drive() { python3 scripts/drive-fixture.py "$WORK/s" "$@"; }
drive                                         # what can be pressed now
```

A new profile starts at first-run setup. A local stand-in is the model, with one fixed reply:

```sh
MODEL=$(python3 -c 'import json,sys; print(json.loads(sys.stdin.readline())["model_url"])' < "$WORK/app.log")
drive onboarding-language-continue onboarding-models-api onboarding-vendor-trigger \
  onboarding-vendor-preset-custom onboarding-vendor-url "=$MODEL" onboarding-vendor-key =test-key \
  onboarding-vendor-save onboarding-open
drive input =hello send --snap "$WORK/app/reply.png"
drive --size 480x800 --snap "$WORK/app/narrow.png"
drive --quit
```

Start again with the same `--directory` to see whether something was really saved; the stand-in's
address is new then, so the model has to be connected again. `app/client.log` is the client's
output and `app/account-requests.log` what the stand-in was asked.

## 4. A Bot's tools and failures

The stand-in calls no tools. Runs with tools, retries, interruptions and restarts, against
scripted model replies, take a few seconds:

```sh
python3 scripts/eval-runtime.py "$SERVER" --runs 1 --require-trace
```

## 5. Linux workspace and browser checks

Use a disposable non-root Linux account with Bubblewrap, user namespaces and a supported browser. Allow the test account to reach the tool listener on `127.0.0.2`. Keep the normal test suite on the default profile. Run these extra checks separately after building the server tests.

```sh
GENMUBOT_ISOLATE_WORKSPACES=1 cargo test --locked -p genmubot-server --lib -- \
  --ignored --test-threads=1 isolated_linux
```

These checks use temporary workspaces and a local tool fixture. They cover concurrent mounts, provider launch rules, browser takeover, handback and idle shutdown without signing in to a provider.
