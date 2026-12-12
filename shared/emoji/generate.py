"""Generate offline picker and Rust allowlist from emojibase-data@17.0.0 unpacked directory.
Usage: python3 shared/emoji/generate.py /path/to/emojibase/package
Download: https://registry.npmjs.org/emojibase-data/-/emojibase-data-17.0.0.tgz
"""
import hashlib, json, pathlib, sys
root = pathlib.Path(__file__).resolve().parents[2]
source = pathlib.Path(sys.argv[1])
assert json.loads((source/'package.json').read_text())['version'] == '17.0.0'
unicode_file = pathlib.Path(__file__).with_name('emoji-test-17.0.txt')
canonical = {}
for line in unicode_file.read_text().splitlines():
    if '; fully-qualified' in line:
        emoji = ''.join(chr(int(x,16)) for x in line.split(';')[0].split())
        canonical[emoji.replace('\ufe0f','')] = emoji
zh = json.loads((source/'zh/data.json').read_text())
en = {x['hexcode']: x for x in json.loads((source/'en/data.json').read_text())}
def item(x, english):
    emoji = canonical.get(x['emoji'].replace('\ufe0f',''))
    if not emoji: return None
    return {'emoji': emoji, 'label': x['label'], 'search': ' '.join([x['label'],english.get('label',''),*x.get('tags',[]),*english.get('tags',[]),emoji]).lower()}
entries=[]
for x in sorted(zh,key=lambda e:e.get('order',-1)):
    english=en[x['hexcode']]
    base=item(x,english)
    if not base: continue
    eng_skins={s['hexcode']:s for s in english.get('skins',[])}
    variants=[item(s,eng_skins.get(s['hexcode'],{})) for s in x.get('skins',[])]
    entries.append({**base,'group':x['group'],'variants':[s for s in variants if s]})
allowed=[e['emoji'] for x in entries for e in [x,*x['variants']]]
assert len(allowed)==len(set(allowed))
assert set(allowed)==set(canonical.values()), 'Every fully-qualified RGI emoji must be reachable'
metadata={'emojibase':'17.0.0','unicode':'17.0','cldr':'48','count':len(allowed),'baseCount':len(entries),'emojiTestSha256':hashlib.sha256(unicode_file.read_bytes()).hexdigest(),'source':'https://www.unicode.org/Public/17.0.0/emoji/emoji-test.txt'}
for path,value in [(root/'shared/emoji/catalog.json',entries),(root/'shared/emoji-allowed.json',allowed),(root/'shared/emoji/metadata.json',metadata)]:
    path.write_text(json.dumps(value,ensure_ascii=False,separators=(',',':'))+'\n')
print(metadata)
