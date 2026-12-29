# Offline emoji catalog

- **Emojibase data 17.0.0 / Unicode Emoji 17.0 / CLDR 48**, Chinese annotations and English search terms. https://emojibase.dev/docs/datasets/
- **3,944 fully-qualified RGI emoji sequences**, 1,914 base entries. Every sequence in the official Unicode 17 `emoji-test.txt` fully-qualified set is reachable. Components such as standalone skin modifiers and regional-indicator letters are not complete RGI emoji and are intentionally excluded.
- `catalog.json` stores compact `[emoji, label, extra_search, group]` tuples (with an optional 5th `[[emoji, label, extra_search], ...]` skin-variant list) shown and searched by the desktop client's picker (`client-rune/src/view/emoji_picker.rs`). Emoji are drawn as text with the system's or the client's own emoji font; no images, remote sprites or runtime data requests.
- `server/build.rs` extracts all 3,944 base and variant sequences from `catalog.json` and DEFLATE-packs the canonical allowlist consumed by `server/src/bot_config.rs`. Emojibase's optional VS16 forms are canonicalized to official fully-qualified Unicode strings.

## Regeneration

Download and unpack `https://registry.npmjs.org/emojibase-data/-/emojibase-data-17.0.0.tgz`, then from repository root run:

```
python3 shared/emoji/generate.py /path/to/unpacked/package [/path/to/emoji-test-17.0.txt]
```

and run the server's and the desktop client's tests. When the optional second path is omitted, the generator downloads `https://www.unicode.org/Public/17.0.0/emoji/emoji-test.txt` and verifies its SHA-256 (`1d8a944f88d7952f7ef7c5167fef3c67995bcae24543949710231b03a201acda`). Emojibase (MIT) and the Unicode data (Unicode-3.0) are credited, with their licence texts, by `scripts/credits.py`.
