// Runs ahead of a widget's code in every host: QuickJS on the desktop and on the server, and a
// Web Worker in the website's demo. Every host talks to it through `__host(op, json)` alone.
"use strict";
(() => {
  const g = globalThis;
  // QuickJS frees weak entries unsafely (quickjs-ng#1835); no widget needs them.
  for (const name of ["WeakMap", "WeakSet", "WeakRef", "FinalizationRegistry"]) delete g[name];
  const parseJSON = JSON.parse, stringifyJSON = JSON.stringify;
  const { keys: jsonKeys, entries: objectEntries, freeze: freezeObject, create: jsonObject, setPrototypeOf: jsonPrototype, defineProperty: jsonProperty } = Object;
  const jsonArray = Array.isArray, numberIsFinite = Number.isFinite;
  const toNumber = Number, toString = String, toBoolean = Boolean, mathMax = Math.max;
  const bind = (fn) => Function.prototype.call.bind(fn);
  const strInc = bind(String.prototype.includes), strStarts = bind(String.prototype.startsWith);
  const strSlice = bind(String.prototype.slice), strUpper = bind(String.prototype.toUpperCase);
  const reExec = bind(RegExp.prototype.exec), reTest = (re, s) => reExec(re, s) !== null;
  const arrInc = bind(Array.prototype.includes), arrSome = bind(Array.prototype.some);
  const arrEvery = bind(Array.prototype.every), arrMap = bind(Array.prototype.map);
  const arrFilter = bind(Array.prototype.filter), arrFlat = bind(Array.prototype.flat);
  const arrPush = bind(Array.prototype.push), setHas = bind(Set.prototype.has);
  const mapGet = bind(Map.prototype.get), mapSet = bind(Map.prototype.set);
  const mapDel = bind(Map.prototype.delete), mapEntries = bind(Map.prototype.entries);
  const def = (o, k, v) => jsonProperty(o, k, { __proto__: null, value: v, writable: true, enumerable: true, configurable: true });
  function deepFreeze(v) {
    if (v === null || typeof v !== "object") return v;
    // By index: guest code can replace the array iterator that for…of calls.
    const keys = jsonKeys(v);
    for (let i = 0; i < keys.length; i++) deepFreeze(v[keys[i]]);
    return freezeObject(v);
  }
  function snapshot(value, callbacks = false) {
    const kind = typeof value;
    if (kind === "bigint") throw new TypeError("JSON data cannot contain bigint");
    if (value === null || kind !== "object")
      return !callbacks && (kind === "function" || kind === "symbol") ? undefined : value;
    if (jsonArray(value)) {
      const len = value.length, out = [];
      out.length = len;
      jsonPrototype(out, null);
      for (let i = 0; i < len; i++) {
        const item = snapshot(value[i], callbacks), stored = !callbacks && item === undefined ? null : item;
        if (stored !== undefined) def(out, i, stored);
      }
      return out;
    }
    const out = jsonObject(null), keys = jsonKeys(value);
    for (let i = 0; i < keys.length; i++) {
      const key = keys[i], raw = value[key];
      if (callbacks && key === "toJSON" && typeof raw === "function") continue;
      const item = snapshot(raw, callbacks);
      if (item !== undefined) def(out, key, item);
    }
    return out;
  }
  // Always a snapshot, whatever the prototypes look like: a toJSON inherited from further up, or
  // set on a live object, would replace what was checked.
  const encode = (value) => stringifyJSON(snapshot(value));

  const KINDS = {
    __proto__: null,
    card: ["cover", "source", "logo", "icon", "title", "hero", "press", "fold", "folded", "key"],
    text: ["value", "tone", "size", "clamp", "align"], rows: ["lined", "key"],
    row: ["title", "meta", "tag", "tone", "notes", "value", "image", "round", "logo", "icon", "press", "open", "key"],
    pairs: ["items"], steps: ["items", "current"], badge: ["value", "tone"],
    icon: ["name", "tone", "size"], stat: ["label", "value", "press", "selected"],
    stack: [], columns: [], spread: [], spacer: [], grid: ["min"],
    button: ["label", "press", "variant", "tone", "icon", "disabled", "key"],
    input: ["value", "placeholder", "kind", "change", "submit", "key"],
    select: ["value", "options", "change", "key"], tabs: ["value", "options", "change", "key"],
    toggle: ["label", "value", "change", "key"], check: ["label", "value", "change", "key"],
    slider: ["label", "value", "min", "max", "step", "change", "key"],
    bars: ["values", "labels", "label", "unit", "height"], line: ["values", "labels", "label", "unit", "height"],
    ring: ["value", "max", "label", "tone", "center", "size"], progress: ["value", "max", "label", "tone"],
    draw: ["width", "height", "shapes", "press", "move", "key"],
    image: ["src", "alt", "size", "ratio", "round", "caption", "dark"],
    link: ["label", "url"], empty: ["value"],
  };
  const ENUMS = {
    __proto__: null,
    "icon.size": ["small", "large"], "text.size": ["small", "body", "stat", "hero"], "text.align": ["start", "center", "end"],
    "button.variant": ["primary", "secondary"], "input.kind": ["text", "number", "password", "date", "time", "multiline"],
    "image.size": ["logo", "small", "medium", "full"], "image.ratio": ["square", "wide", "tall"],
  };
  const HANDLERS = new Set(["press", "change", "submit", "move", "key"]);
  const isHandler = (t, k) => setHas(HANDLERS, k) && (k !== "key" || t === "draw");
  const PARENTS = new Set(["card", "rows", "row", "stack", "columns", "spread", "grid"]);
  const TRAILING = new Set(["text", "badge", "icon", "button", "toggle", "check"]);
  const TONES = new Set(["success", "warning", "danger", "iris"]), LEGEND = ["accent", "success", "warning", "danger"];
  const ICONS = new Set([
    "search", "plus", "check", "x", "sparkles", "star", "smile", "thumbs-up", "thumbs-down",
    "gift", "trophy", "zap", "snowflake", "paw", "user", "bot", "calendar", "calendar-clock",
    "chart", "trending-up", "dashboard", "grid", "list-checks", "sliders", "mail", "inbox",
    "send", "reply", "archive", "trash", "file", "file-text", "folder", "paperclip", "copy",
    "pencil", "newspaper", "download", "upload", "refresh", "repeat", "store", "credit-card",
    "boxes", "palette", "shield-check", "globe", "terminal", "alert", "alert-circle",
    "arrow-left", "arrow-up", "chevron-left", "chevron-right", "chevron-down", "clock",
    "play", "pause", "bell", "flame", "heart", "sun", "moon", "bookmark", "filter", "link",
    "volume",
  ]);
  const COLORS = new Set(["text", "muted", "accent", "surface", "success", "warning", "danger", "iris"]);
  const NEEDS_RE = /^(secret:[a-z][a-z0-9_]{0,31}|schedule)$/, SOURCE_RE = /^[a-z][a-zA-Z0-9_]{0,31}$/;
  const HTTPS_SRC_RE = /^https:\/\/[^/\s]+/, SECRET_ANY_RE = /\{secret:/, SECRET_PH_RE = /\{secret:([a-z0-9_]+)\}/g;
  const DATA_IMG_RE = /^data:image\/(png|jpeg|gif|webp);base64,[A-Za-z0-9+/=]+$/, HTTPS_URL_RE = /^https:\/\/[^\s]+$/;
  const HEX_RE = /^#[0-9a-f]{6}([0-9a-f]{2})?$/i, LINE_RE = /widget\.js:(\d+)/;
  const NODE_LIMIT = 4000, SOURCE_LIMIT = 8, BAR_LIMIT = 64, LINE_LIMIT = 512;

  let spec = null, privateData = false, code = "", seen = "{}", handlers = [];
  let ctx = { __proto__: null, data: {}, errors: {}, kept: null, width: 270, locale: "zh", currency: "JPY", dark: false, bot_id: "", island_id: "" };
  let pending = new Map(), timers = new Map(), nextId = 1, scheduled = false;
  const fresh = () => ({ __proto__: null, requests: [], open: [], refresh: [], notify: [] });
  let effects = fresh();
  const fail = (m) => { throw new Error(m); };
  const plain = (v) => v !== null && typeof v === "object" && !jsonArray(v);

  // ---- components ----
  const kids = (list) =>
    arrMap(arrFilter(arrFlat(list, Infinity), (c) => c !== null && c !== undefined && c !== false && c !== true && c !== ""),
      (c) => (typeof c === "string" || typeof c === "number" ? g.text(c) : c));
  const node = (t, p = {}, c) => (c ? { t, p, c: kids(c) } : { t, p });
  const withProps = (t) => (p, ...c) => (plain(p) && !p.t ? node(t, p, c) : node(t, {}, [p, ...c]));
  const chart = (t) => (v, l, p = {}) => plain(v) ? node(t, v) : plain(l) ? node(t, { ...l, values: v }) : node(t, { ...p, values: v, labels: l });
  for (const t of ["card", "grid", "rows"]) g[t] = withProps(t);
  for (const t of ["stack", "columns", "spread"]) g[t] = (...c) => node(t, {}, c);
  for (const t of ["stat", "input", "select", "toggle", "check", "slider", "tabs", "ring", "progress", "draw"]) g[t] = (p) => node(t, p);
  g.spacer = () => node("spacer"); g.text = (v, p = {}) => node("text", { ...p, value: String(v) });
  g.row = (p, ...c) => node("row", p, c.length ? c : undefined); g.pairs = (items) => node("pairs", { items });
  g.steps = (items, current = 0) => node("steps", { items, current }); g.badge = (v, tone) => node("badge", { value: String(v), tone });
  g.icon = (name, p = {}) => node("icon", { ...p, name }); g.button = (label, press, p = {}) => node("button", { ...p, label, press });
  g.bars = chart("bars"); g.line = chart("line"); g.image = (src, p = {}) => node("image", { ...p, src });
  g.link = (label, url) => node("link", { label, url }); g.empty = (v) => node("empty", { value: String(v) });

  // ---- host effects ----
  const listTimers = () => { const out = []; for (const [id, t] of mapEntries(timers)) arrPush(out, [id, t.ms]); return out; };
  g.keep = (v) => { const text = encode(v ?? null); if (text.length > 256 * 1024) fail("keep() takes up to 256 KB"); ctx.kept = parseJSON(text); effects.keep = ctx.kept; };
  g.request = ({ connector, method = "POST", path, query, body, done } = {}) => {
    if (typeof connector !== "string" || typeof path !== "string" || !strStarts(path, "/")) fail("request() needs a connector and a path starting with /");
    const id = nextId++;
    if (typeof done === "function") mapSet(pending, id, done);
    arrPush(effects.requests, { id, connector, method: strUpper(toString(method)), path, query, body });
    return id;
  };
  g.open = (u) => { if (!allowed(u)) fail(`open() can't take ${u}`); arrPush(effects.open, u); };
  g.refresh = (n) => arrPush(effects.refresh, n ?? null);
  g.every = (ms, fn) => {
    if (typeof fn !== "function") fail("every(ms, fn) needs a function");
    const id = nextId++; mapSet(timers, id, { ms: mathMax(16, toNumber(ms) || 0), fn }); effects.timers = listTimers(); return id;
  };
  g.stop = (id) => { mapDel(timers, id); effects.timers = listTimers(); };
  g.notify = (title, body = "") => {
    if (!scheduled) fail("notify() only works inside schedule.run");
    arrPush(effects.notify, { title: strSlice(toString(title), 0, 80), body: strSlice(toString(body), 0, 240) });
  };

  // ---- formatting; QuickJS has no Intl ----
  const WORDS = {
    zh: ["刚刚", "{0}分钟前", "{0}小时前", "{0}天前"], "zh-Hant": ["剛剛", "{0}分鐘前", "{0}小時前", "{0}天前"], en: ["just now", "{0}m ago", "{0}h ago", "{0}d ago"],
    ja: ["たった今", "{0}分前", "{0}時間前", "{0}日前"], ko: ["방금", "{0}분 전", "{0}시간 전", "{0}일 전"], id: ["baru saja", "{0} menit lalu", "{0} jam lalu", "{0} hari lalu"],
    de: ["gerade eben", "vor {0} Min.", "vor {0} Std.", "vor {0} Tg."], es: ["ahora mismo", "hace {0} min", "hace {0} h", "hace {0} d"], fr: ["à l’instant", "il y a {0} min", "il y a {0} h", "il y a {0} j"],
    it: ["adesso", "{0} min fa", "{0} h fa", "{0} g fa"], nl: ["zojuist", "{0} min. geleden", "{0} u. geleden", "{0} d. geleden"], pl: ["przed chwilą", "{0} min temu", "{0} godz. temu", "{0} dn. temu"],
    pt: ["agora mesmo", "há {0} min", "há {0} h", "há {0} d"], ru: ["только что", "{0} мин назад", "{0} ч назад", "{0} дн. назад"], tr: ["az önce", "{0} dk. önce", "{0} sa. önce", "{0} gün önce"],
  };
  const time = (v) => { const at = v instanceof Date ? v : new Date(typeof v === "number" && v < 1e12 ? v * 1000 : v); if (Number.isNaN(at.getTime())) fail(`Not a date: ${v}`); return at; };
  const pad = (n) => String(n).padStart(2, "0");
  g.ago = (v) => {
    const s = (Date.now() - time(v).getTime()) / 1000, w = WORDS[ctx.locale] ?? WORDS.en;
    if (s < 60) return w[0];
    if (s < 3600) return w[1].replace("{0}", Math.floor(s / 60));
    if (s < 86400) return w[2].replace("{0}", Math.floor(s / 3600));
    return s < 86400 * 30 ? w[3].replace("{0}", Math.floor(s / 86400)) : g.date(v);
  };
  g.date = (v, style = "date") => {
    const at = time(v), day = `${at.getMonth() + 1}/${at.getDate()}`, clock = `${pad(at.getHours())}:${pad(at.getMinutes())}`;
    return style === "time" ? clock : style === "full" ? `${at.getFullYear()}/${day} ${clock}` : at.getFullYear() === new Date().getFullYear() ? day : `${at.getFullYear()}/${day}`;
  };
  g.duration = (sec) => { const s = Math.max(0, Math.round(Number(sec) || 0)), h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60); return h ? `${h}:${pad(m)}:${pad(s % 60)}` : `${m}:${pad(s % 60)}`; };
  g.number = (v, d = 0) => { const n = Number(v), [w, f] = Math.abs(n).toFixed(d).split("."); return `${n < 0 ? "-" : ""}${w.replace(/\B(?=(\d{3})+(?!\d))/g, ",")}${f ? `.${f}` : ""}`; };
  const SYMBOLS = { JPY: "¥", CNY: "¥", USD: "$", EUR: "€", GBP: "£" };
  g.money = (a, c = ctx.currency) => `${SYMBOLS[c] ?? `${c} `}${g.number(a, c === "JPY" ? 0 : 2)}`;

  // ---- registration ----
  g.widget = (given) => {
    if (spec) fail("Call widget() once");
    if (!plain(given) || typeof given.view !== "function") fail("widget({ view }) needs a view function");
    const rawNeeds = given.needs ?? [];
    if (!jsonArray(rawNeeds)) fail('needs takes "secret:name" and "schedule"');
    const needs = deepFreeze(snapshot(rawNeeds));
    if (arrSome(needs, (n) => typeof n !== "string" || !reTest(NEEDS_RE, n))) fail('needs takes "secret:name" and "schedule"');
    const rawSources = given.sources ?? {};
    if (!plain(rawSources)) fail(`sources takes up to ${SOURCE_LIMIT} named sources`);
    const sources = deepFreeze(snapshot(rawSources));
    if (jsonKeys(sources).length > SOURCE_LIMIT) fail(`sources takes up to ${SOURCE_LIMIT} named sources`);
    for (const [name, source] of objectEntries(sources)) checkSource(name, source, needs);
    let schedule;
    if (given.schedule !== undefined) {
      const s = given.schedule, every = toNumber(s?.every);
      if (!arrInc(needs, "schedule")) fail('A schedule needs "schedule" in needs');
      if (!plain(s) || typeof s.run !== "function" || !numberIsFinite(every) || !(every >= 300)) fail("schedule takes { every: seconds of at least 300, run }");
      schedule = freezeObject({ __proto__: null, every, run: s.run });
    }
    spec = { __proto__: null, view: given.view, needs, sources, schedule };
  };
  function checkSource(name, source, needs) {
    if (!reTest(SOURCE_RE, name)) fail(`Source name ${name} must be a short identifier`);
    if (!plain(source)) fail(`Source ${name} must be an object`);
    const every = source.every ?? 0;
    if (typeof every !== "number" || !numberIsFinite(every) || (every !== 0 && every < 60)) fail(`Source ${name}: every is 0 or at least 60 seconds`);
    if (source.connector !== undefined) {
      if (typeof source.connector !== "string" || typeof source.get !== "string" || !strStarts(source.get, "/")) fail(`Source ${name}: a connector source is { connector, get: "/path" }`);
      return;
    }
    const u = source.get ?? source.post;
    if (typeof u !== "string" || !reTest(HTTPS_SRC_RE, u) || (source.get && source.post)) fail(`Source ${name}: give get or post with an https:// address`);
    if (source.headers !== undefined && !plain(source.headers)) fail(`Source ${name}: headers must be an object`);
    for (const [key, val] of objectEntries(source.headers ?? {})) {
      if (typeof val !== "string") fail(`Source ${name}: header ${key} must be text`);
      SECRET_PH_RE.lastIndex = 0;
      let m;
      while ((m = reExec(SECRET_PH_RE, val)) !== null) if (!arrInc(needs, `secret:${m[1]}`)) fail(`Source ${name} uses secret:${m[1]}; add it to needs`);
    }
    if (reTest(SECRET_ANY_RE, u) || reTest(SECRET_ANY_RE, stringifyJSON(source.body ?? null))) fail(`Source ${name}: a secret only goes in headers`);
  }
  const isPrivate = (sources = spec?.sources ?? {}) => {
    if (privateData) return true;
    // By index: guest code can replace the array iterator that for…of calls.
    const names = jsonKeys(sources);
    for (let i = 0; i < names.length; i++) { const s = sources[names[i]]; if (s.connector || strInc(encode(s.headers ?? {}), "{secret:")) return (privateData = true); }
    return false;
  };
  function allowed(u) {
    if (typeof u !== "string") return false;
    if (reTest(DATA_IMG_RE, u)) return true;
    return reTest(HTTPS_URL_RE, u) && u.length <= 2048 && (!isPrivate() || strInc(code, u) || strInc(seen, u));
  }

  // ---- checking what view() returned ----
  function check(n, depth, count) {
    if (!plain(n) || typeof n.t !== "string" || !KINDS[n.t]) fail(`Unknown part ${encode(n?.t ?? n)}`);
    if (++count.n > NODE_LIMIT) fail(`A view has up to ${NODE_LIMIT} parts`);
    if (depth > 24) fail("Parts nest up to 24 deep");
    const keys = KINDS[n.t], p = jsonObject(null);
    for (const [k, v] of objectEntries(n.p ?? {})) {
      if (v === undefined || v === null) continue;
      if (!arrInc(keys, k)) fail(`${n.t} has no ${k}`);
      if (isHandler(n.t, k)) { if (typeof v !== "function") fail(`${n.t}.${k} must be a function`); p[k] = { __proto__: null, $h: arrPush(handlers, v) - 1 }; }
      else p[k] = v;
    }
    props(n.t, p);
    const out = { __proto__: null, t: n.t, p };
    if (n.c) {
      if (!setHas(PARENTS, n.t)) fail(`${n.t} can't hold other parts`);
      if (!jsonArray(n.c)) fail(`${n.t} children must be a list`);
      out.c = arrMap(kids(n.c), (c) => check(c, depth + 1, count));
      if (n.t === "row" && (out.c.length > 2 || arrSome(out.c, (c) => !setHas(TRAILING, c.t)))) fail(`A row ends in up to two of ${[...TRAILING]}`);
    }
    return out;
  }
  const str = (p, k, t) => { if (p[k] === undefined) return; if (typeof p[k] === "number") p[k] = toString(p[k]); if (typeof p[k] !== "string") fail(`${t}.${k} must be text`); };
  const num = (p, k, t) => { if (p[k] !== undefined && !numberIsFinite(p[k])) fail(`${t}.${k} must be a number`); };
  const bool = (p, k, t) => { if (p[k] !== undefined && typeof p[k] !== "boolean") fail(`${t}.${k} must be a boolean`); };
  const url = (p, k, t) => { if (p[k] !== undefined && !allowed(p[k])) fail(`${t}.${k} can't take ${p[k]}`); };
  function props(t, p) {
    for (const k of ["source", "title", "hero", "label", "meta", "tag", "placeholder", "alt", "caption", "center", "unit"]) str(p, k, t);
    for (const k of ["fold", "folded", "lined", "disabled"]) bool(p, k, t);
    for (const k of ["clamp", "current", "min", "max", "step", "width", "height"]) num(p, k, t);
    for (const k of ["logo", "cover", "image", "open"]) url(p, k, t);
    if (t !== "draw" && p.key !== undefined && (typeof p.key !== "string" || p.key.length > 64)) fail(`${t}.key must be text up to 64 chars`);
    if (t === "toggle" || t === "check") bool(p, "value", t);
    else if (t === "ring" || t === "slider" || t === "progress") num(p, "value", t);
    else str(p, "value", t);
    if (t === "image") url(p, "src", t);
    if (t === "link") url(p, "url", t);
    const tones = [...({ __proto__: null, text: ["muted", "strong"], icon: ["muted", "info"] }[t] ?? []), ...TONES];
    if (p.tone !== undefined && !arrInc(tones, p.tone)) fail(`${t}.tone is one of ${tones}`);
    if (t === "icon" ? !setHas(ICONS, p.name) : p.icon !== undefined && !setHas(ICONS, p.icon)) fail(`An icon is one of ${[...ICONS].join(", ")}`);
    for (const k of ["size", "align", "variant", "kind", "ratio"]) {
      const opts = ENUMS[`${t}.${k}`];
      if (opts && p[k] !== undefined && !arrInc(opts, p[k])) fail(`${t}.${k} is one of ${opts}`);
    }
    if (t === "row" && p.notes !== undefined) {
      if (!jsonArray(p.notes) || p.notes.length > 8) fail("row.notes takes up to 8 items");
      p.notes = arrMap(p.notes, (it) => typeof it === "string" ? [it, ""] : plain(it) && typeof it.text === "string" && (it.tone == null || setHas(TONES, it.tone)) ? [it.text, it.tone ?? ""] : fail(`row.notes items are text or { text, tone } (tone: ${[...TONES]})`));
    }
    if (t === "pairs") {
      if (!jsonArray(p.items) || arrSome(p.items, (i) => !jsonArray(i) || i.length < 2 || i.length > 3 || (i[2] !== undefined && !arrInc(LEGEND, i[2])))) fail(`pairs takes [[name, value], …]; a third item is one of ${LEGEND}`);
      p.items = arrMap(p.items, (i) => (i[2] ? [toString(i[0]), toString(i[1]), i[2]] : [toString(i[0]), toString(i[1])]));
    }
    if (t === "steps") { if (!jsonArray(p.items) || !p.items.length) fail("steps takes a list of names"); p.items = arrMap(p.items, toString); }
    if (t === "select" || t === "tabs") {
      if (!jsonArray(p.options)) fail(`${t}.options is a list`);
      p.options = arrMap(p.options, (o) => (plain(o) ? { value: toString(o.value), label: toString(o.label ?? o.value) } : { value: toString(o), label: toString(o) }));
      if (p.value !== undefined) p.value = toString(p.value);
    }
    if (t === "bars" || t === "line") {
      const limit = t === "bars" ? BAR_LIMIT : LINE_LIMIT, several = t === "line" && jsonArray(p.values) && p.values.length > 0 && arrEvery(p.values, jsonArray);
      if (several && (p.values.length > LEGEND.length || arrSome(p.values, (l) => arrSome(l, (v) => !numberIsFinite(v))))) fail(`line takes a list of numbers, or up to ${LEGEND.length} such lists`);
      if (!several && (!jsonArray(p.values) || arrSome(p.values, (v) => !numberIsFinite(v)))) fail(`${t} takes a list of numbers`);
      if (several ? arrSome(p.values, (l) => l.length > limit) : p.values.length > limit) fail(`${t} takes up to ${limit} numbers`);
      if (p.labels !== undefined) { if (!jsonArray(p.labels) || p.labels.length > limit) fail(`${t}.labels takes up to ${limit} items`); p.labels = arrMap(p.labels, toString); }
      if (p.height !== undefined && (p.height < 48 || p.height > 220)) fail(`${t}.height is between 48 and 220`);
    }
    if (t === "ring") {
      if (p.center !== undefined && p.center.length > 24) fail("ring.center is up to 24 chars");
      if (p.size !== undefined) { num(p, "size", t); if (p.size < 44 || p.size > 128) fail("ring.size is between 44 and 128"); }
    }
    if ((t === "ring" || t === "progress") && !numberIsFinite(p.value)) fail(`${t} takes { value, max }`);
    if (t === "stat" && p.selected !== undefined) p.selected = toBoolean(p.selected);
    if (t === "draw") { if (p.press && p.move) fail("draw takes press or move, not both: move's up phase is the tap"); shapes(p); }
  }
  const color = (v) => { if (v !== undefined && (typeof v !== "string" || !(setHas(COLORS, v) || reTest(HEX_RE, v)))) fail(`A color is one of ${[...COLORS]} or #rrggbb`); };
  const SHAPE_ARITY = { __proto__: null, rect: [4, "rect: [x, y, w, h]"], circle: [3, "circle: [cx, cy, r]"], arc: [5, "arc: [cx, cy, r, from, to]"] };
  const SHAPE_KINDS = ["rect", "circle", "arc", "line", "polygon", "label"];
  function shapes(p) {
    if (!(p.width > 0 && p.height > 0)) fail("draw takes { width, height, shapes }");
    if (!jsonArray(p.shapes) || p.shapes.length > 2000) fail("draw.shapes is a list of up to 2000 shapes");
    const pts = (v) => jsonArray(v) && v.length >= 2 && arrEvery(v, (q) => jsonArray(q) && q.length === 2 && arrEvery(q, numberIsFinite));
    for (let i = 0; i < p.shapes.length; i++) {
      const s = p.shapes[i]; if (!plain(s)) fail("Each shape is an object");
      const kind = arrFilter(SHAPE_KINDS, (k) => s[k] !== undefined);
      if (kind.length !== 1) fail("A shape is one of rect, circle, arc, line, polygon or label");
      const k = kind[0], v = s[k], ar = SHAPE_ARITY[k];
      if (ar && !(jsonArray(v) && v.length === ar[0] && arrEvery(v, numberIsFinite))) fail(ar[1]);
      if ((k === "line" || k === "polygon") && !pts(v)) fail(`${k}: [[x, y], …]`);
      if (k === "label") { if (!(jsonArray(v) && v.length === 3 && numberIsFinite(v[0]) && numberIsFinite(v[1]))) fail("label: [x, y, text]"); v[2] = toString(v[2]); }
      color(s.fill); color(s.stroke);
      for (const prop of ["radius", "width", "size", "opacity"]) if (s[prop] !== undefined && !numberIsFinite(s[prop])) fail(`shape.${prop} must be a number`);
    }
  }

  // ---- host bridge ----
  const call = (fn, ...a) => { effects = fresh(); fn(...a); return effects; };
  const ops = {
    __proto__: null,
    load: ({ source }) => {
      code = source; if (!spec) fail("The code has to call widget({ … })");
      const initial = { __proto__: null, ...effects, timers: listTimers() }; effects = fresh();
      return { __proto__: null, needs: spec.needs, sources: spec.sources, schedule: spec.schedule ? { __proto__: null, every: toNumber(spec.schedule.every) } : null, private: isPrivate(spec.sources), initial };
    },
    set: (patch) => {
      const next = { __proto__: null, ...ctx, ...patch };
      if (typeof patch?.bot_id !== "string") next.bot_id = ctx.bot_id;
      if (typeof patch?.island_id !== "string") next.island_id = ctx.island_id;
      ctx = next;
      if (patch?.data) seen = encode(ctx.data);
      return null;
    },
    render: () => { handlers = []; const tree = snapshot(spec.view({ ...ctx }), true); return check(jsonArray(tree) || !plain(tree) || !tree.t ? g.stack(tree) : tree, 0, { n: 0 }); },
    event: ({ handler, value }) => { const fn = handlers[handler]; if (!fn) fail("That part is gone"); return call(fn, value); },
    tick: ({ timer }) => { const t = mapGet(timers, timer); return t ? call(t.fn) : fresh(); },
    done: ({ id, reply, error }) => { const fn = mapGet(pending, id); mapDel(pending, id); return fn ? call(fn, reply ?? null, error ?? null) : fresh(); },
    schedule: () => { scheduled = true; try { return call(spec.schedule.run, { ...ctx }); } finally { scheduled = false; } },
  };

  // ---- board(): unified Genmubot board primitive ----
  const BOARD_TONES = { light: "#fbfaf7", dark: "#2a2933", ivory: "#f6efe2", red: "#ef4765", yellow: "#f2b705" };
  const BOARD_INKS = { light: "#2a2933", dark: "#fbfaf7", ivory: "#2a2933", red: "#ffffff", yellow: "#2a2933" };
  const isSq = (at) => Array.isArray(at) && at.length === 2 && at.every(Number.isInteger);
  const PENTAGON = [[0, -0.5], [0.36, -0.3], [0.44, 0.5], [-0.44, 0.5], [-0.36, -0.3]];
  function drawBoardPiece(out, x, y, cell, p) {
    const r = cell * (Number.isFinite(p.scale) ? p.scale : 0.42), named = BOARD_TONES[p.tone] ?? p.tone, tone = named ?? BOARD_TONES.light;
    if (p.shape === "x") { const d = r * 0.62, ink = { stroke: named ?? "accent", width: cell * 0.1 }; return out.push({ line: [[x - d, y - d], [x + d, y + d]], ...ink }, { line: [[x - d, y + d], [x + d, y - d]], ...ink }); }
    if (p.shape === "o") return out.push({ circle: [x, y, r * 0.68], stroke: named ?? "text", width: cell * 0.1 });
    const s = p.down ? -1 : 1, edge = { stroke: p.tone === "dark" || p.tone === "red" ? "#ffffff26" : "#00000029", width: 1 };
    if (p.shape === "pentagon") { const [w, h] = [r * 1.9, r * 2.15], at = (dy) => PENTAGON.map(([a, b]) => [x + a * w, y + s * b * h + dy]); out.push({ polygon: at(r * 0.1), fill: "#000000", opacity: 0.16 }, { polygon: at(0), fill: tone, ...edge }); }
    else { out.push({ circle: [x, y + r * 0.1, r], fill: "#000000", opacity: 0.18 }, { circle: [x, y, r], fill: tone, ...edge }); if (p.ring) out.push({ circle: [x, y, r * 0.8], stroke: p.ring, width: 1, opacity: 0.55 }); }
    if (p.label != null) out.push({ label: [x, y + (p.shape === "pentagon" ? s * r * 0.12 : 0), String(p.label)], fill: p.ink ?? BOARD_INKS[p.tone] ?? BOARD_INKS.light, size: Number.isFinite(p.font) ? p.font : r * 1.2 });
  }
  g.board = (o = {}) => {
    const rows = Math.floor(o.rows), cols = Math.floor(o.cols);
    if (!(rows >= 1 && rows <= 25 && cols >= 1 && cols <= 25)) throw new Error("board takes { rows, cols } from 1 to 25");
    const cell = o.cell > 0 ? o.cell : 40, top = o.top > 0 ? o.top : 0, bottom = o.bottom > 0 ? o.bottom : 0;
    const grid = o.grid ?? "squares", W = cols * cell, H = top + rows * cell + bottom;
    const place = (r, c) => (o.flip ? [rows - 1 - r, cols - 1 - c] : [r, c]);
    const centre = (r, c) => { const [y, x] = place(r, c); return [x * cell + cell / 2, top + y * cell + cell / 2]; };
    const out = top || bottom ? [{ rect: [0, 0, W, H], fill: "muted", opacity: 0.05 }, { rect: [0, top, W, rows * cell], fill: "muted", opacity: 0.12 }] : [{ rect: [0, 0, W, H], fill: "muted", opacity: 0.12 }];
    const dot = (at, r, extra) => out.push({ circle: [...centre(...at), cell * r], ...extra });
    const tint = (at, fill, opacity) => { const [y, x] = place(...at); out.push({ rect: [x * cell, top + y * cell, cell, cell], fill, opacity }); };
    const line = { stroke: "muted", opacity: 0.55, width: 1 };
    if (grid === "checker") for (let r = 0; r < rows; r++) for (let c = 0; c < cols; c++) if ((r + c) % 2) tint([r, c], "accent", 0.22);
    if (grid === "squares" || grid === "lines") {
      const ink = grid === "lines" ? { ...line, width: cell * 0.05, opacity: 0.6 } : line, inset = grid === "lines" ? cell * 0.12 : 0;
      for (let i = 1; i < cols; i++) out.push({ line: [[i * cell, top + inset], [i * cell, top + rows * cell - inset]], ...ink });
      for (let i = 1; i < rows; i++) out.push({ line: [[inset, top + i * cell], [W - inset, top + i * cell]], ...ink });
    }
    if (grid === "points") {
      for (let r = 0; r < rows; r++) out.push({ line: [centre(r, 0), centre(r, cols - 1)], ...line, opacity: 0.75 });
      for (let c = 0; c < cols; c++) out.push({ line: [centre(0, c), centre(rows - 1, c)], ...line, opacity: 0.75 });
    }
    if (grid === "holes") { out.push({ rect: [0, top, W, rows * cell], fill: "accent", opacity: 0.22 }); for (let r = 0; r < rows; r++) for (let c = 0; c < cols; c++) dot([r, c], 0.4, { fill: "surface" }); }
    for (const at of o.stars ?? []) dot(at, 0.09, { fill: "muted" });
    out.push(...(o.under ?? []));
    const round = !["squares", "checker", "lines"].includes(grid), edge = cell * 0.07;
    const mark = (at, fill, opacity) => (round ? dot(at, 0.48, { fill, opacity }) : tint(at, fill, opacity));
    for (const at of o.last ?? []) if (isSq(at)) {
      if (round) mark(at, "accent", 0.22);
      else { const [y, x] = place(...at); out.push({ rect: [x * cell + edge / 2, top + y * cell + edge / 2, cell - edge, cell - edge], stroke: "accent", width: edge, radius: cell * 0.12, opacity: 0.85 }); }
    }
    if (isSq(o.pick)) mark(o.pick, "accent", 0.45);
    if (isSq(o.alert)) dot(o.alert, 0.47, { fill: "danger", opacity: 0.5 });
    const held = new Map();
    for (const p of o.pieces ?? []) if (isSq(p?.at)) { drawBoardPiece(out, ...centre(...p.at), cell, p); held.set(String(p.at), p); }
    const to = (o.last ?? []).at(-1), bare = round && isSq(to) && held.get(String(to));
    if (bare && bare.label === undefined && !bare.shape) dot(to, 0.13, { fill: "accent" });
    if (round && isSq(o.pick)) dot(o.pick, 0.47, { stroke: "accent", width: cell * 0.06 });
    for (const at of o.hints ?? []) if (isSq(at)) dot(at, held.has(String(at)) ? 0.46 : 0.13, held.has(String(at)) ? { stroke: "text", opacity: 0.32, width: cell * 0.07 } : { fill: "text", opacity: 0.24 });
    out.push(...(o.over ?? []));
    const press = typeof o.press === "function" ? (p) => {
      if (!p || !Number.isFinite(p.x) || !Number.isFinite(p.y)) return;
      const [y, x] = [Math.floor((p.y - top) / cell), Math.floor(p.x / cell)];
      o.press(y >= 0 && y < rows && x >= 0 && x < cols ? place(y, x) : null, p);
    } : undefined;
    return g.draw({ width: W, height: H, shapes: out, press, ...(o.key ? { key: o.key } : {}) });
  };

  jsonProperty(g, "__locale", { value: () => ctx.locale });
  jsonProperty(g, "__host", {
    value: (op, json) => {
      try {
        if (!ops[op]) fail(`Unknown op ${op}`);
        const res = ops[op](parseJSON(json)) ?? null;
        return encode({ ok: res });
      } catch (error) {
        const where = reExec(LINE_RE, toString(error?.stack ?? ""));
        return encode({ error: `${where ? `widget.js:${where[1]} ` : ""}${error?.message ?? error}` });
      }
    },
  });
})();
