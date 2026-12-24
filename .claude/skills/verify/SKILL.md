---
description: Check a Genmubot change by using the app, not only its tests. Run it in an isolated profile, press through the changed flow, take wide and narrow screenshots and read them. Use after any change to the desktop client or the server.
---

# Verify a change

Tests prove the parts. This proves that a person can use the result. Everything here stays away
from an installed Genmubot, its data, and the CLIs, chats and sign-ins on the computer. The server
in step 3 may look up public version numbers online. Drawing needs a GPU.

Pick the steps that reach what changed. Documentation and test-only changes need none.

## 1. Build

```sh
WORK=$(mktemp -d)          # on a machine with its own rule for temporary files, follow that rule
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
drive() { python3 .claude/skills/verify/drive.py "$WORK/s" "$@"; }
drive                                         # what can be pressed now
```

A new profile starts at first-run setup. A local stand-in is the model, with one fixed reply:

```sh
MODEL=$(python3 -c 'import json,sys; print(json.loads(sys.stdin.readline())["model_url"])' < "$WORK/app.log")
drive onboarding-language-continue onboarding-models-api onboarding-vendor-trigger \
  onboarding-vendor-preset-custom onboarding-vendor-url "=$MODEL" onboarding-vendor-key =test-key \
  onboarding-vendor-save onboarding-appearance-next onboarding-look-done onboarding-open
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

## 5. Look, then report

Open every picture and check it against [the design rules](../../../docs/DESIGN.md): nothing cut
off, overlapping, shifted or bare on the background, in both widths. Try the empty, long and
failed cases of what changed. A picture nobody looked at proves nothing.

In the PR, give the commit, the steps pressed, what was seen and what was not covered: a real
model or account, another system, a real display. Then quit what you started and delete `$WORK`.
