# Offline emoji catalog

- **Emojibase data 17.0.0 / Unicode Emoji 17.0 / CLDR 48**, Chinese annotations and English search terms. https://emojibase.dev/docs/datasets/
- **3,944 fully-qualified RGI emoji sequences**, 1,914 base entries. Every sequence in the official Unicode 17 `emoji-test.txt` fully-qualified set is reachable. Components such as standalone skin modifiers and regional-indicator letters are not complete RGI emoji and are intentionally excluded.
- `catalog.json` is what the desktop client's picker (`client-rune/src/view/emoji_picker.rs`) shows and searches. Emoji are drawn as text with the system's or the client's own emoji font; no images, remote sprites or runtime data requests.
- `shared/emoji-allowed.json` is the exact canonical selection array consumed by Rust (`server/src/bot_config.rs`); catalog and allowlist are generated together. Emojibase's optional VS16 forms are canonicalized to official fully-qualified Unicode strings.

## Regeneration

Download and unpack `https://registry.npmjs.org/emojibase-data/-/emojibase-data-17.0.0.tgz`, then from repository root run:

```
python3 shared/emoji/generate.py /path/to/unpacked/package
```

and run the server's and the desktop client's tests. The generator uses checked-in `shared/emoji/emoji-test-17.0.txt` from https://www.unicode.org/Public/17.0.0/emoji/emoji-test.txt. Metadata records its SHA-256. Updating requires updating the versioned source and generator version assertion, regenerating, and reviewing counts/tests. Emojibase (MIT) and the Unicode data (Unicode-3.0) are credited, with their licence texts, by `scripts/credits.py`; the Unicode source keeps its own header.
