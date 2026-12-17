"""Generate offline picker catalog from emojibase-data@17.0.0 unpacked directory.
Usage: python3 shared/emoji/generate.py /path/to/emojibase/package [/path/to/emoji-test-17.0.txt]
Download: https://registry.npmjs.org/emojibase-data/-/emojibase-data-17.0.0.tgz
"""
import hashlib, json, pathlib, sys, urllib.request

EMOJI_TEST_URL = 'https://www.unicode.org/Public/17.0.0/emoji/emoji-test.txt'
EMOJI_TEST_SHA256 = '1d8a944f88d7952f7ef7c5167fef3c67995bcae24543949710231b03a201acda'

root = pathlib.Path(__file__).resolve().parents[2]
source = pathlib.Path(sys.argv[1])
assert json.loads((source / 'package.json').read_text())['version'] == '17.0.0'
raw_unicode = (
    pathlib.Path(sys.argv[2]).read_bytes()
    if len(sys.argv) > 2
    else urllib.request.urlopen(EMOJI_TEST_URL).read()
)
assert hashlib.sha256(raw_unicode).hexdigest() == EMOJI_TEST_SHA256
canonical = {}
for line in raw_unicode.decode('utf-8').splitlines():
    if '; fully-qualified' in line:
        emoji = ''.join(chr(int(x, 16)) for x in line.split(';')[0].split())
        canonical[emoji.replace('\ufe0f', '')] = emoji
zh = json.loads((source / 'zh/data.json').read_text())
en = {x['hexcode']: x for x in json.loads((source / 'en/data.json').read_text())}


def compact_extra(emoji, label, raw_search):
    label_low = label.lower()
    tokens = list(dict.fromkeys(raw_search.split()))
    return ' '.join(
        t
        for i, t in enumerate(tokens)
        if t not in label_low
        and t not in emoji
        and not any(
            t in other
            for j, other in enumerate(tokens)
            if i != j and (len(other) > len(t) or (len(other) == len(t) and j < i))
        )
    )


def item(x, english):
    emoji = canonical.get(x['emoji'].replace('\ufe0f', ''))
    if not emoji:
        return None
    label = x['label']
    search = ' '.join(
        [label, english.get('label', ''), *x.get('tags', []), *english.get('tags', []), emoji]
    ).lower()
    return [emoji, label, compact_extra(emoji, label, search)]


entries, allowed = [], []
for x in sorted(zh, key=lambda e: e.get('order', -1)):
    english = en[x['hexcode']]
    base = item(x, english)
    if not base:
        continue
    eng_skins = {s['hexcode']: s for s in english.get('skins', [])}
    variants = [s for s in (item(s, eng_skins.get(s['hexcode'], {})) for s in x.get('skins', [])) if s]
    allowed.extend([base[0], *(v[0] for v in variants)])
    entries.append([*base, x['group'], variants] if variants else [*base, x['group']])
assert len(allowed) == len(set(allowed))
assert set(allowed) == set(canonical.values()), 'Every fully-qualified RGI emoji must be reachable'
(root / 'shared/emoji/catalog.json').write_text(
    json.dumps(entries, ensure_ascii=False, separators=(',', ':')) + '\n'
)
print({'emojibase': '17.0.0', 'unicode': '17.0', 'cldr': '48', 'count': len(allowed), 'baseCount': len(entries), 'emojiTestSha256': EMOJI_TEST_SHA256, 'source': EMOJI_TEST_URL})
