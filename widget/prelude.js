// Runs ahead of a widget's code in every host: QuickJS on the desktop and on the server, and a
// Web Worker in the website's demo. In QuickJS the widget only gets these globals; it has no
// network, no DOM and no storage of its own. Every host talks to it through `__host(op, json)`
// alone. See docs/widgets.md.
"use strict";
(() => {
  const g = globalThis;
  // QuickJS frees weak entries unsafely (quickjs-ng#1835); no widget needs them.
  for (const name of ["WeakMap", "WeakSet", "WeakRef", "FinalizationRegistry"]) delete g[name];
  // Capture the JSON entries before guest code; encode only detached data without toJSON hooks.
  const parseJSON = JSON.parse;
  const stringifyJSON = JSON.stringify;
  const jsonKeys = Object.keys;
  const objectEntries = Object.entries;
  const freezeObject = Object.freeze;
  const jsonObject = Object.create;
  const jsonArray = Array.isArray;
  const jsonPrototype = Object.setPrototypeOf;
  const jsonProperty = Object.defineProperty;
  const callFn = Function.prototype.call;
  const stringIncludes = callFn.bind(String.prototype.includes);
  const stringStartsWith = callFn.bind(String.prototype.startsWith);
  const stringSlice = callFn.bind(String.prototype.slice);
  const stringToUpperCase = callFn.bind(String.prototype.toUpperCase);
  const regexExec = callFn.bind(RegExp.prototype.exec);
  const regexTest = (re, s) => regexExec(re, s) !== null;
  const arrayIncludes = callFn.bind(Array.prototype.includes);
  const arraySome = callFn.bind(Array.prototype.some);
  const arrayEvery = callFn.bind(Array.prototype.every);
  const arrayMap = callFn.bind(Array.prototype.map);
  const arrayFilter = callFn.bind(Array.prototype.filter);
  const arrayFlat = callFn.bind(Array.prototype.flat);
  const arrayPush = callFn.bind(Array.prototype.push);
  const setHas = callFn.bind(Set.prototype.has);
  const mapGet = callFn.bind(Map.prototype.get);
  const mapSet = callFn.bind(Map.prototype.set);
  const mapDelete = callFn.bind(Map.prototype.delete);
  const mapEntries = callFn.bind(Map.prototype.entries);
  const numberIsFinite = Number.isFinite;
  const numberIsInteger = Number.isInteger;
  const toNumber = Number;
  const toString = String;
  const toBoolean = Boolean;
  const mathMax = Math.max;
  function deepFreeze(value) {
    if (value === null || typeof value !== "object") return value;
    const keys = jsonKeys(value);
    for (let i = 0; i < keys.length; i++) deepFreeze(value[keys[i]]);
    return freezeObject(value);
  }
  function snapshot(value, callbacks = false) {
    const kind = typeof value;
    if (kind === "bigint") throw new TypeError("JSON data cannot contain bigint");
    if (value === null || kind !== "object")
      return !callbacks && (kind === "function" || kind === "symbol") ? undefined : value;
    const array = jsonArray(value);
    const out = array ? [] : jsonObject(null);
    if (array) {
      out.length = value.length;
      // Input arrays still need their ordinary component validation methods. Export arrays
      // have no prototype, so neither own nor inherited serialization hooks can run.
      if (!callbacks) jsonPrototype(out, null);
    }
    const keys = jsonKeys(value);
    for (let i = 0; i < keys.length; i++) {
      const key = keys[i];
      const item = snapshot(value[key], callbacks);
      if (item !== undefined)
        jsonProperty(out, key, { __proto__: null, value: item, writable: true, enumerable: true, configurable: true });
    }
    return out;
  }
  const encode = (value) => stringifyJSON(snapshot(value));
  const KINDS = {
    __proto__: null,
    card: ["cover", "source", "logo", "icon", "title", "hero", "press", "fold", "folded", "key"],
    text: ["value", "tone", "size", "clamp", "align"],
    rows: ["lined", "key"],
    row: ["title", "meta", "tag", "tone", "notes", "value", "image", "round", "logo", "icon", "press", "open", "key"],
    pairs: ["items"],
    steps: ["items", "current"],
    badge: ["value", "tone"],
    icon: ["name", "tone", "size"],
    stat: ["label", "value", "press", "selected"],
    stack: [],
    columns: [],
    spread: [],
    grid: ["min"],
    spacer: [],
    button: ["label", "press", "variant", "tone", "icon", "disabled", "key"],
    input: ["value", "placeholder", "kind", "change", "submit", "key"],
    select: ["value", "options", "change", "key"],
    toggle: ["label", "value", "change", "key"],
    check: ["label", "value", "change", "key"],
    slider: ["label", "value", "min", "max", "step", "change", "key"],
    tabs: ["value", "options", "change", "key"],
    bars: ["values", "labels", "height"],
    line: ["values", "labels", "height"],
    ring: ["value", "max", "label", "tone", "center", "size"],
    progress: ["value", "max", "label", "tone"],
    draw: ["width", "height", "shapes", "press", "move", "key"],
    image: ["src", "alt", "size", "ratio", "round", "caption", "dark"],
    link: ["label", "url"],
    empty: ["value"],
  };
  const HANDLERS = new Set(["press", "change", "submit", "move", "key"]);
  const isHandler = (t, key) => setHas(HANDLERS, key) && (key !== "key" || t === "draw");
  const PARENTS = new Set(["card", "rows", "row", "stack", "columns", "spread", "grid"]);
  // What a row holds at its trailing edge.
  const TRAILING = new Set(["text", "badge", "icon", "button", "toggle", "check"]);
  const TONES = new Set(["success", "warning", "danger", "iris"]);
  // The colours of a chart's series, in the order several lines take them.
  const LEGEND = ["accent", "success", "warning", "danger"];
  // The workbench's own glyphs; client-rune/src/view/widget/nodes.rs draws each name.
  const ICONS = new Set([
    "search", "plus", "check", "x", "sparkles", "star", "smile", "thumbs-up", "thumbs-down", "gift", "trophy", "zap",
    "snowflake", "paw", "user", "bot", "calendar", "calendar-clock", "chart", "trending-up", "dashboard", "grid",
    "list-checks", "sliders", "mail", "inbox", "send", "reply", "archive", "trash", "file", "file-text", "folder",
    "paperclip", "copy", "pencil", "newspaper", "download", "upload", "refresh", "repeat", "store", "credit-card",
    "boxes", "palette", "shield-check", "globe", "terminal", "alert", "alert-circle", "arrow-left", "arrow-up",
    "chevron-left", "chevron-right", "chevron-down", "clock", "play", "pause", "bell", "flame", "heart", "sun", "moon",
    "bookmark", "filter", "link", "volume",
  ]);
  const COLORS = new Set(["text", "muted", "accent", "surface", "success", "warning", "danger", "iris"]);
  const NEEDS = /^(secret:[a-z][a-z0-9_]{0,31}|schedule)$/;
  const SOURCE_NAME_RE = /^[a-z][a-zA-Z0-9_]{0,31}$/;
  const HTTPS_SOURCE_RE = /^https:\/\/[^/\s]+/;
  const SECRET_ANY_RE = /\{secret:/;
  const SECRET_PLACEHOLDER_RE = /\{secret:([a-z0-9_]+)\}/g;
  const DATA_IMAGE_RE = /^data:image\/(png|jpeg|gif|webp);base64,[A-Za-z0-9+/=]+$/;
  const HTTPS_URL_RE = /^https:\/\/[^\s]+$/;
  const HEX_COLOR_RE = /^#[0-9a-f]{6}([0-9a-f]{2})?$/i;
  const WIDGET_LINE_RE = /widget\.js:(\d+)/;
  const NODE_LIMIT = 4000;
  const SOURCE_LIMIT = 8;
  const BAR_LIMIT = 64;
  const LINE_LIMIT = 512;

  let spec = null;
  let privateData = false;
  let code = "";
  let ctx = {
    __proto__: null,
    data: {},
    errors: {},
    kept: null,
    width: 270,
    locale: "zh",
    currency: "JPY",
    dark: false,
    bot_id: "",
    island_id: "",
  };
  let seen = "{}";
  let handlers = [];
  let pending = new Map();
  let timers = new Map();
  let nextId = 1;
  let effects = fresh();
  let scheduled = false;

  function fresh() {
    return { __proto__: null, requests: [], open: [], refresh: [], notify: [] };
  }
  const fail = (message) => {
    throw new Error(message);
  };
  const plain = (value) => value !== null && typeof value === "object" && !jsonArray(value);

  // ---- components ----
  const kids = (list) =>
    arrayMap(
      arrayFilter(
        arrayFlat(list, Infinity),
        (c) => c !== null && c !== undefined && c !== false && c !== true && c !== "",
      ),
      (c) => (typeof c === "string" || typeof c === "number" ? g.text(c) : c),
    );
  const node = (t, p = {}, c) => (c ? { t, p, c: kids(c) } : { t, p });
  const withProps = (t) => (props, ...c) =>
    plain(props) && !props.t ? node(t, props, c) : node(t, {}, [props, ...c]);
  g.card = withProps("card");
  g.grid = withProps("grid");
  g.stack = (...c) => node("stack", {}, c);
  g.columns = (...c) => node("columns", {}, c);
  g.spread = (...c) => node("spread", {}, c);
  g.rows = withProps("rows");
  g.spacer = () => node("spacer");
  g.text = (value, props = {}) => node("text", { ...props, value: String(value) });
  g.row = (props, ...c) => node("row", props, c.length ? c : undefined);
  g.pairs = (items) => node("pairs", { items });
  g.steps = (items, current = 0) => node("steps", { items, current });
  g.badge = (value, tone) => node("badge", { value: String(value), tone });
  g.icon = (name, props = {}) => node("icon", { ...props, name });
  g.stat = (props) => node("stat", props);
  g.button = (label, press, props = {}) => node("button", { ...props, label, press });
  g.input = (props) => node("input", props);
  g.select = (props) => node("select", props);
  g.toggle = (props) => node("toggle", props);
  g.check = (props) => node("check", props);
  g.slider = (props) => node("slider", props);
  g.tabs = (props) => node("tabs", props);
  const chart = (t) => (values, labels, props = {}) =>
    plain(values)
      ? node(t, values)
      : plain(labels)
        ? node(t, { ...labels, values })
        : node(t, { ...props, values, labels });
  g.bars = chart("bars");
  g.line = chart("line");
  g.ring = (props) => node("ring", props);
  g.progress = (props) => node("progress", props);
  g.draw = (props) => node("draw", props);
  g.image = (src, props = {}) => node("image", { ...props, src });
  g.link = (label, url) => node("link", { label, url });
  g.empty = (value) => node("empty", { value: String(value) });

  // ---- what a widget can ask of its host ----
  g.keep = (value) => {
    const text = encode(value ?? null);
    if (text.length > 256 * 1024) fail("keep() takes up to 256 KB");
    ctx.kept = parseJSON(text);
    effects.keep = ctx.kept;
  };
  g.request = ({ connector, method = "POST", path, query, body, done } = {}) => {
    if (typeof connector !== "string" || typeof path !== "string" || !stringStartsWith(path, "/"))
      fail("request() needs a connector and a path starting with /");
    const id = nextId++;
    if (typeof done === "function") mapSet(pending, id, done);
    arrayPush(effects.requests, {
      id,
      connector,
      method: stringToUpperCase(toString(method)),
      path,
      query,
      body,
    });
    return id;
  };
  g.open = (url) => {
    if (!allowed(url)) fail(`open() can't take ${url}`);
    arrayPush(effects.open, url);
  };
  g.refresh = (name) => arrayPush(effects.refresh, name ?? null);
  g.every = (ms, fn) => {
    if (typeof fn !== "function") fail("every(ms, fn) needs a function");
    const id = nextId++;
    mapSet(timers, id, { ms: mathMax(16, toNumber(ms) || 0), fn });
    effects.timers = list();
    return id;
  };
  g.stop = (id) => {
    mapDelete(timers, id);
    effects.timers = list();
  };
  g.notify = (title, body = "") => {
    if (!scheduled) fail("notify() only works inside schedule.run");
    arrayPush(effects.notify, {
      title: stringSlice(toString(title), 0, 80),
      body: stringSlice(toString(body), 0, 240),
    });
  };
  const list = () => {
    const out = [];
    for (const [id, t] of mapEntries(timers)) arrayPush(out, [id, t.ms]);
    return out;
  };

  // ---- formatting; QuickJS has no Intl ----
  const WORDS = {
    zh: { now: "刚刚", m: "{0}分钟前", h: "{0}小时前", d: "{0}天前" },
    "zh-Hant": { now: "剛剛", m: "{0}分鐘前", h: "{0}小時前", d: "{0}天前" },
    en: { now: "just now", m: "{0}m ago", h: "{0}h ago", d: "{0}d ago" },
    ja: { now: "たった今", m: "{0}分前", h: "{0}時間前", d: "{0}日前" },
    ko: { now: "방금", m: "{0}분 전", h: "{0}시간 전", d: "{0}일 전" },
    id: { now: "baru saja", m: "{0} menit lalu", h: "{0} jam lalu", d: "{0} hari lalu" },
    de: { now: "gerade eben", m: "vor {0} Min.", h: "vor {0} Std.", d: "vor {0} Tg." },
    es: { now: "ahora mismo", m: "hace {0} min", h: "hace {0} h", d: "hace {0} d" },
    fr: { now: "à l’instant", m: "il y a {0} min", h: "il y a {0} h", d: "il y a {0} j" },
    it: { now: "adesso", m: "{0} min fa", h: "{0} h fa", d: "{0} g fa" },
    nl: { now: "zojuist", m: "{0} min. geleden", h: "{0} u. geleden", d: "{0} d. geleden" },
    pl: { now: "przed chwilą", m: "{0} min temu", h: "{0} godz. temu", d: "{0} dn. temu" },
    pt: { now: "agora mesmo", m: "há {0} min", h: "há {0} h", d: "há {0} d" },
    ru: { now: "только что", m: "{0} мин назад", h: "{0} ч назад", d: "{0} дн. назад" },
    tr: { now: "az önce", m: "{0} dk. önce", h: "{0} sa. önce", d: "{0} gün önce" },
  };
  const words = () => WORDS[ctx.locale] ?? WORDS.en;
  const time = (value) => {
    const at = value instanceof Date ? value : new Date(typeof value === "number" && value < 1e12 ? value * 1000 : value);
    if (Number.isNaN(at.getTime())) fail(`Not a date: ${value}`);
    return at;
  };
  const pad = (n) => String(n).padStart(2, "0");
  g.ago = (value) => {
    const s = (Date.now() - time(value).getTime()) / 1000;
    const w = words();
    if (s < 60) return w.now;
    if (s < 3600) return w.m.replace("{0}", Math.floor(s / 60));
    if (s < 86400) return w.h.replace("{0}", Math.floor(s / 3600));
    if (s < 86400 * 30) return w.d.replace("{0}", Math.floor(s / 86400));
    return g.date(value);
  };
  g.date = (value, style = "date") => {
    const at = time(value);
    const day = `${at.getMonth() + 1}/${at.getDate()}`;
    const clock = `${pad(at.getHours())}:${pad(at.getMinutes())}`;
    if (style === "time") return clock;
    if (style === "full") return `${at.getFullYear()}/${day} ${clock}`;
    return at.getFullYear() === new Date().getFullYear() ? day : `${at.getFullYear()}/${day}`;
  };
  g.duration = (seconds) => {
    const s = Math.max(0, Math.round(Number(seconds) || 0));
    const h = Math.floor(s / 3600);
    const m = Math.floor((s % 3600) / 60);
    return h ? `${h}:${pad(m)}:${pad(s % 60)}` : `${m}:${pad(s % 60)}`;
  };
  g.number = (value, digits = 0) => {
    const n = Number(value);
    const [whole, part] = Math.abs(n).toFixed(digits).split(".");
    const grouped = whole.replace(/\B(?=(\d{3})+(?!\d))/g, ",");
    return `${n < 0 ? "-" : ""}${grouped}${part ? `.${part}` : ""}`;
  };
  const SYMBOLS = { JPY: "¥", CNY: "¥", USD: "$", EUR: "€", GBP: "£" };
  g.money = (amount, currency = ctx.currency) =>
    `${SYMBOLS[currency] ?? `${currency} `}${g.number(amount, currency === "JPY" ? 0 : 2)}`;

  // ---- registration ----
  g.widget = (given) => {
    if (spec) fail("Call widget() once");
    if (!plain(given) || typeof given.view !== "function") fail("widget({ view }) needs a view function");
    const rawNeeds = given.needs ?? [];
    if (!jsonArray(rawNeeds)) fail("needs takes \"secret:name\" and \"schedule\"");
    const needs = deepFreeze(snapshot(parseJSON(encode(rawNeeds)), true));
    if (!jsonArray(needs) || arraySome(needs, (n) => typeof n !== "string" || !regexTest(NEEDS, n)))
      fail("needs takes \"secret:name\" and \"schedule\"");
    const rawSources = given.sources ?? {};
    if (!plain(rawSources)) fail(`sources takes up to ${SOURCE_LIMIT} named sources`);
    const sources = deepFreeze(snapshot(parseJSON(encode(rawSources)), true));
    if (!plain(sources) || jsonKeys(sources).length > SOURCE_LIMIT)
      fail(`sources takes up to ${SOURCE_LIMIT} named sources`);
    for (const [name, source] of objectEntries(sources)) checkSource(name, source, needs);
    let schedule;
    if (given.schedule !== undefined) {
      const s = given.schedule;
      if (!arrayIncludes(needs, "schedule")) fail("A schedule needs \"schedule\" in needs");
      const every = toNumber(s?.every);
      if (!plain(s) || typeof s.run !== "function" || !numberIsFinite(every) || !(every >= 300))
        fail("schedule takes { every: seconds of at least 300, run }");
      schedule = freezeObject({ __proto__: null, every, run: s.run });
    }
    spec = { __proto__: null, view: given.view, needs, sources, schedule };
  };
  function checkSource(name, source, needs) {
    if (!regexTest(SOURCE_NAME_RE, name)) fail(`Source name ${name} must be a short identifier`);
    if (!plain(source)) fail(`Source ${name} must be an object`);
    const every = source.every ?? 0;
    if (typeof every !== "number" || !numberIsFinite(every) || (every !== 0 && every < 60))
      fail(`Source ${name}: every is 0 or at least 60 seconds`);
    if (source.connector !== undefined) {
      if (typeof source.connector !== "string" || typeof source.get !== "string" || !stringStartsWith(source.get, "/"))
        fail(`Source ${name}: a connector source is { connector, get: "/path" }`);
      return;
    }
    const url = source.get ?? source.post;
    if (typeof url !== "string" || !regexTest(HTTPS_SOURCE_RE, url) || (source.get && source.post))
      fail(`Source ${name}: give get or post with an https:// address`);
    if (source.headers !== undefined && !plain(source.headers))
      fail(`Source ${name}: headers must be an object`);
    for (const [key, value] of objectEntries(source.headers ?? {})) {
      if (typeof value !== "string") fail(`Source ${name}: header ${key} must be text`);
      SECRET_PLACEHOLDER_RE.lastIndex = 0;
      let match;
      while ((match = regexExec(SECRET_PLACEHOLDER_RE, value)) !== null) {
        if (!arrayIncludes(needs, `secret:${match[1]}`))
          fail(`Source ${name} uses secret:${match[1]}; add it to needs`);
      }
    }
    if (regexTest(SECRET_ANY_RE, url) || regexTest(SECRET_ANY_RE, encode(source.body ?? null)))
      fail(`Source ${name}: a secret only goes in headers`);
  }
  // A widget that reads private data may only show or open addresses it already has.
  // Remember privacy from the exact source snapshot handed to the host. Once private,
  // guest edits to its original declarations cannot make this runtime public again.
  const isPrivate = (sources = spec?.sources ?? {}) => {
    if (privateData) return true;
    const names = jsonKeys(sources);
    for (let i = 0; i < names.length; i++) {
      const source = sources[names[i]];
      if (source.connector || stringIncludes(encode(source.headers ?? {}), "{secret:"))
        return (privateData = true);
    }
    return false;
  };
  function allowed(url) {
    if (typeof url !== "string") return false;
    if (regexTest(DATA_IMAGE_RE, url)) return true;
    if (!regexTest(HTTPS_URL_RE, url) || url.length > 2048) return false;
    return !isPrivate() || stringIncludes(code, url) || stringIncludes(seen, url);
  }

  // ---- checking what view() returned ----
  function check(n, depth, count) {
    if (!plain(n) || typeof n.t !== "string" || !KINDS[n.t]) fail(`Unknown part ${encode(n?.t ?? n)}`);
    if (++count.n > NODE_LIMIT) fail(`A view has up to ${NODE_LIMIT} parts`);
    if (depth > 24) fail("Parts nest up to 24 deep");
    const keys = KINDS[n.t];
    const p = jsonObject(null);
    for (const [key, value] of objectEntries(n.p ?? {})) {
      if (value === undefined || value === null) continue;
      if (!arrayIncludes(keys, key)) fail(`${n.t} has no ${key}`);
      if (isHandler(n.t, key)) {
        if (typeof value !== "function") fail(`${n.t}.${key} must be a function`);
        p[key] = { $h: arrayPush(handlers, value) - 1 };
      } else p[key] = value;
    }
    props(n.t, p);
    const out = { __proto__: null, t: n.t, p };
    if (n.c) {
      if (!setHas(PARENTS, n.t)) fail(`${n.t} can't hold other parts`);
      if (!jsonArray(n.c)) fail(`${n.t} children must be a list`);
      out.c = arrayMap(kids(n.c), (c) => check(c, depth + 1, count));
      if (n.t === "row" && (out.c.length > 2 || arraySome(out.c, (c) => !setHas(TRAILING, c.t))))
        fail(`A row ends in up to two of ${[...TRAILING]}`);
    }
    return out;
  }
  const str = (p, key, t) => {
    if (p[key] === undefined) return;
    if (typeof p[key] === "number") p[key] = toString(p[key]);
    if (typeof p[key] !== "string") fail(`${t}.${key} must be text`);
  };
  const num = (p, key, t) => {
    if (p[key] !== undefined && !numberIsFinite(p[key])) fail(`${t}.${key} must be a number`);
  };
  const bool = (p, key, t) => {
    if (p[key] !== undefined && typeof p[key] !== "boolean") fail(`${t}.${key} must be a boolean`);
  };
  const url = (p, key, t) => {
    if (p[key] !== undefined && !allowed(p[key])) fail(`${t}.${key} can't take ${p[key]}`);
  };
  const tone = (p, t) => {
    const all = [...({ __proto__: null, text: ["muted", "strong"], icon: ["muted"] }[t] ?? []), ...TONES];
    if (p.tone !== undefined && !arrayIncludes(all, p.tone)) fail(`${t}.tone is one of ${all}`);
  };
  function props(t, p) {
    for (const key of ["source", "title", "hero", "label", "meta", "tag", "placeholder", "alt", "caption", "center"]) str(p, key, t);
    for (const key of ["fold", "folded", "lined", "disabled"]) bool(p, key, t);
    if (t !== "draw" && p.key !== undefined) {
      if (typeof p.key !== "string") fail(`${t}.key must be text`);
      if (p.key.length > 64) fail(`${t}.key is up to 64 chars`);
    }
    if (t === "toggle" || t === "check") {
      if (p.value !== undefined && typeof p.value !== "boolean") fail(`${t}.value must be a boolean`);
    } else if (t === "ring" || t === "slider" || t === "progress") num(p, "value", t);
    else str(p, "value", t);
    for (const key of ["clamp", "current", "min", "max", "step", "width", "height"]) num(p, key, t);
    for (const key of ["logo", "cover", "image", "open"]) url(p, key, t);
    if (t === "image") url(p, "src", t);
    if (t === "link") url(p, "url", t);
    tone(p, t);
    if (t === "icon" ? !setHas(ICONS, p.name) : p.icon !== undefined && !setHas(ICONS, p.icon))
      fail(`An icon is one of ${[...ICONS].join(", ")}`);
    if (t === "icon" && p.size !== undefined && !arrayIncludes(["small", "large"], p.size)) fail("icon.size is small or large");
    if (t === "text") {
      if (p.size !== undefined && !arrayIncludes(["small", "body", "stat", "hero"], p.size)) fail("text.size is small, body, stat or hero");
      if (p.align !== undefined && !arrayIncludes(["start", "center", "end"], p.align)) fail("text.align is start, center or end");
    }
    if (t === "button" && p.variant !== undefined && !arrayIncludes(["primary", "secondary"], p.variant))
      fail("button.variant is primary or secondary");
    if (t === "input" && p.kind !== undefined && !arrayIncludes(["text", "number", "password", "date", "time", "multiline"], p.kind))
      fail("input.kind is text, number, password, date, time or multiline");
    if (t === "image" && p.size !== undefined && !arrayIncludes(["logo", "small", "medium", "full"], p.size))
      fail("image.size is logo, small, medium or full");
    if (t === "image" && p.ratio !== undefined && !arrayIncludes(["square", "wide", "tall"], p.ratio))
      fail("image.ratio is square, wide or tall");
    if (t === "row" && p.notes !== undefined) {
      if (!jsonArray(p.notes) || p.notes.length > 8) fail("row.notes takes up to 8 items");
      p.notes = arrayMap(p.notes, (item) => {
        if (typeof item === "string") return [item, ""];
        if (
          plain(item) &&
          typeof item.text === "string" &&
          (item.tone === undefined || item.tone === null || setHas(TONES, item.tone))
        )
          return [item.text, item.tone ?? ""];
        fail(`row.notes items are text or { text, tone } (tone: ${[...TONES]})`);
      });
    }
    // A third item colours a dot ahead of the name: the legend of a chart drawn beside it.
    if (t === "pairs" && (!jsonArray(p.items) || arraySome(p.items, (i) => !jsonArray(i) || i.length < 2 || i.length > 3 || (i[2] !== undefined && !arrayIncludes(LEGEND, i[2])))))
      fail(`pairs takes [[name, value], …]; a third item is one of ${LEGEND}`);
    if (t === "pairs") p.items = arrayMap(p.items, ([a, b, dot]) => (dot ? [toString(a), toString(b), dot] : [toString(a), toString(b)]));
    if (t === "steps" && (!jsonArray(p.items) || !p.items.length)) fail("steps takes a list of names");
    if (t === "steps") p.items = arrayMap(p.items, toString);
    if (t === "select" || t === "tabs") {
      if (!jsonArray(p.options)) fail(`${t}.options is a list`);
      p.options = arrayMap(p.options, (o) => (plain(o) ? { value: toString(o.value), label: toString(o.label ?? o.value) } : { value: toString(o), label: toString(o) }));
      if (p.value !== undefined) p.value = toString(p.value);
    }
    // A line can be several: one list of numbers each, drawn in LEGEND's order.
    const several = t === "line" && jsonArray(p.values) && p.values.length > 0 && arrayEvery(p.values, jsonArray);
    if (several && (p.values.length > LEGEND.length || arraySome(p.values, (list) => arraySome(list, (v) => !numberIsFinite(v)))))
      fail(`line takes a list of numbers, or up to ${LEGEND.length} such lists`);
    if ((t === "bars" || t === "line") && !several && (!jsonArray(p.values) || arraySome(p.values, (v) => !numberIsFinite(v))))
      fail(`${t} takes a list of numbers`);
    if (t === "bars" && p.values.length > BAR_LIMIT)
      fail(`bars takes up to ${BAR_LIMIT} numbers`);
    if (t === "line" && (several ? arraySome(p.values, (list) => list.length > LINE_LIMIT) : p.values.length > LINE_LIMIT))
      fail(`line takes up to ${LINE_LIMIT} numbers`);
    if ((t === "bars" || t === "line") && p.labels !== undefined) {
      if (!jsonArray(p.labels)) fail(`${t}.labels is a list`);
      const limit = t === "bars" ? BAR_LIMIT : LINE_LIMIT;
      if (p.labels.length > limit) fail(`${t}.labels takes up to ${limit} items`);
      p.labels = arrayMap(p.labels, toString);
    }
    if ((t === "bars" || t === "line") && p.height !== undefined && (p.height < 48 || p.height > 220))
      fail(`${t}.height is between 48 and 220`);
    if (t === "ring") {
      if (p.center !== undefined && p.center.length > 24) fail("ring.center is up to 24 chars");
      if (p.size !== undefined) {
        num(p, "size", t);
        if (p.size < 44 || p.size > 128) fail("ring.size is between 44 and 128");
      }
    }
    if ((t === "ring" || t === "progress") && !numberIsFinite(p.value)) fail(`${t} takes { value, max }`);
    if (t === "stat" && p.selected !== undefined) p.selected = toBoolean(p.selected);
    // One release is one event: a second handler's number would be stale once the first redrew.
    if (t === "draw" && p.press && p.move) fail("draw takes press or move, not both: move's up phase is the tap");
    if (t === "draw") shapes(p);
  }
  function color(value) {
    if (value === undefined) return;
    if (typeof value !== "string" || !(setHas(COLORS, value) || regexTest(HEX_COLOR_RE, value)))
      fail(`A color is one of ${[...COLORS]} or #rrggbb`);
  }
  function shapes(p) {
    if (!(p.width > 0 && p.height > 0)) fail("draw takes { width, height, shapes }");
    if (!jsonArray(p.shapes) || p.shapes.length > 2000) fail("draw.shapes is a list of up to 2000 shapes");
    const points = (v) => jsonArray(v) && v.length >= 2 && arrayEvery(v, (q) => jsonArray(q) && q.length === 2 && arrayEvery(q, numberIsFinite));
    for (const s of p.shapes) {
      if (!plain(s)) fail("Each shape is an object");
      const kind = arrayFilter(["rect", "circle", "arc", "line", "polygon", "label"], (k) => s[k] !== undefined);
      if (kind.length !== 1) fail("A shape is one of rect, circle, arc, line, polygon or label");
      const v = s[kind[0]];
      if (kind[0] === "rect" && !(jsonArray(v) && v.length === 4 && arrayEvery(v, numberIsFinite))) fail("rect: [x, y, w, h]");
      if (kind[0] === "circle" && !(jsonArray(v) && v.length === 3 && arrayEvery(v, numberIsFinite))) fail("circle: [cx, cy, r]");
      if (kind[0] === "arc" && !(jsonArray(v) && v.length === 5 && arrayEvery(v, numberIsFinite))) fail("arc: [cx, cy, r, from, to]");
      if ((kind[0] === "line" || kind[0] === "polygon") && !points(v)) fail(`${kind[0]}: [[x, y], …]`);
      if (kind[0] === "label" && !(jsonArray(v) && v.length === 3 && numberIsFinite(v[0]) && numberIsFinite(v[1])))
        fail("label: [x, y, text]");
      if (kind[0] === "label") v[2] = toString(v[2]);
      color(s.fill);
      color(s.stroke);
      for (const key of ["radius", "width", "size", "opacity"]) if (s[key] !== undefined && !numberIsFinite(s[key])) fail(`shape.${key} must be a number`);
    }
  }

  // ---- the one door the hosts use ----
  const call = (fn, ...args) => {
    effects = fresh();
    fn(...args);
    return effects;
  };
  const ops = {
    __proto__: null,
    load: ({ source }) => {
      code = source;
      if (!spec) fail("The code has to call widget({ … })");
      const initial = { ...effects, timers: list() };
      effects = fresh();
      return { ...manifest(), initial };
    },
    set: (patch) => {
      const next = { __proto__: null, ...ctx, ...patch };
      if (typeof patch?.bot_id !== "string") next.bot_id = ctx.bot_id;
      if (typeof patch?.island_id !== "string") next.island_id = ctx.island_id;
      ctx = next;
      if (patch?.data) seen = encode(ctx.data);
      return null;
    },
    render: () => {
      handlers = [];
      const view = { ...ctx };
      const tree = snapshot(spec.view(view), true);
      const root = check(jsonArray(tree) || !plain(tree) || !tree.t ? g.stack(tree) : tree, 0, { n: 0 });
      return root;
    },
    event: ({ handler, value }) => {
      const fn = handlers[handler];
      if (!fn) fail("That part is gone");
      return call(fn, value);
    },
    tick: ({ timer }) => {
      const t = mapGet(timers, timer);
      return t ? call(t.fn) : fresh();
    },
    done: ({ id, reply, error }) => {
      const fn = mapGet(pending, id);
      mapDelete(pending, id);
      return fn ? call(fn, reply ?? null, error ?? null) : fresh();
    },
    schedule: () => {
      scheduled = true;
      try {
        return call(spec.schedule.run, { ...ctx });
      } finally {
        scheduled = false;
      }
    },
  };
  function manifest() {
    const sources = jsonObject(null);
    for (const [name, s] of objectEntries(spec.sources))
      sources[name] = snapshot(parseJSON(encode(s)), true);
    return {
      __proto__: null,
      needs: spec.needs,
      sources,
      schedule: spec.schedule ? { __proto__: null, every: toNumber(spec.schedule.every) } : null,
      private: isPrivate(sources),
    };
  }
  // ---- board(): unified Genmubot board primitive for custom games & grid widgets ----
  const BOARD_TONES = { light: "#fbfaf7", dark: "#2a2933", ivory: "#f6efe2", red: "#ef4765", yellow: "#f2b705" };
  const BOARD_INKS = { light: "#2a2933", dark: "#fbfaf7", ivory: "#2a2933", red: "#ffffff", yellow: "#2a2933" };
  const isBoardSquare = (at) => Array.isArray(at) && at.length === 2 && at.every(Number.isInteger);
  function drawBoardPiece(out, x, y, cell, p) {
    const r = cell * (Number.isFinite(p.scale) ? p.scale : 0.42);
    const tone = BOARD_TONES[p.tone] ?? p.tone ?? BOARD_TONES.light;
    if (p.shape === "x") {
      const d = r * 0.62;
      const ink = { stroke: p.tone ?? "accent", width: cell * 0.1 };
      out.push({ line: [[x - d, y - d], [x + d, y + d]], ...ink }, { line: [[x - d, y + d], [x + d, y - d]], ...ink });
      return;
    }
    if (p.shape === "o") {
      out.push({ circle: [x, y, r * 0.68], stroke: p.tone ?? "text", width: cell * 0.1 });
      return;
    }
    const deep = p.tone === "dark" || p.tone === "red";
    const s = p.down ? -1 : 1;
    const edge = { stroke: deep ? "#ffffff26" : "#00000029", width: 1 };
    if (p.shape === "pentagon") {
      const [w, h] = [r * 1.9, r * 2.15];
      const at = (dy) => [[0, -0.5], [0.36, -0.3], [0.44, 0.5], [-0.44, 0.5], [-0.36, -0.3]].map(([a, b]) => [x + a * w, y + s * b * h + dy]);
      out.push({ polygon: at(r * 0.1), fill: "#000000", opacity: 0.16 }, { polygon: at(0), fill: tone, ...edge });
    } else {
      out.push({ circle: [x, y + r * 0.1, r], fill: "#000000", opacity: 0.18 }, { circle: [x, y, r], fill: tone, ...edge });
      if (p.ring) out.push({ circle: [x, y, r * 0.8], stroke: p.ring, width: 1, opacity: 0.55 });
    }
    if (p.label !== undefined && p.label !== null)
      out.push({ label: [x, y + (p.shape === "pentagon" ? s * r * 0.12 : 0), String(p.label)], fill: p.ink ?? BOARD_INKS[p.tone] ?? BOARD_INKS.light, size: Number.isFinite(p.font) ? p.font : r * 1.2 });
  }
  g.board = (o = {}) => {
    const rows = Math.floor(o.rows);
    const cols = Math.floor(o.cols);
    if (!(rows >= 1 && rows <= 25 && cols >= 1 && cols <= 25)) throw new Error("board takes { rows, cols } from 1 to 25");
    const cell = o.cell > 0 ? o.cell : 40;
    const [top, bottom] = [o.top > 0 ? o.top : 0, o.bottom > 0 ? o.bottom : 0];
    const grid = o.grid ?? "squares";
    const place = (r, c) => (o.flip ? [rows - 1 - r, cols - 1 - c] : [r, c]);
    const centre = (r, c) => {
      const [y, x] = place(r, c);
      return [x * cell + cell / 2, top + y * cell + cell / 2];
    };
    const [W, H] = [cols * cell, top + rows * cell + bottom];
    const out = top || bottom ? [{ rect: [0, 0, W, H], fill: "muted", opacity: 0.05 }, { rect: [0, top, W, rows * cell], fill: "muted", opacity: 0.12 }] : [{ rect: [0, 0, W, H], fill: "muted", opacity: 0.12 }];
    const tint = (at, fill, opacity) => {
      const [y, x] = place(...at);
      out.push({ rect: [x * cell, top + y * cell, cell, cell], fill, opacity });
    };
    const line = { stroke: "muted", opacity: 0.55, width: 1 };
    if (grid === "checker") for (let r = 0; r < rows; r++) for (let c = 0; c < cols; c++) if ((r + c) % 2) tint([r, c], "accent", 0.22);
    if (grid === "squares" || grid === "lines") {
      const ink = grid === "lines" ? { ...line, width: cell * 0.05, opacity: 0.6 } : line;
      const inset = grid === "lines" ? cell * 0.12 : 0;
      for (let i = 1; i < cols; i++) out.push({ line: [[i * cell, top + inset], [i * cell, top + rows * cell - inset]], ...ink });
      for (let i = 1; i < rows; i++) out.push({ line: [[inset, top + i * cell], [W - inset, top + i * cell]], ...ink });
    }
    if (grid === "points") {
      const ends = (a, b) => ({ line: [centre(...a), centre(...b)], ...line, opacity: 0.75 });
      for (let r = 0; r < rows; r++) out.push(ends([r, 0], [r, cols - 1]));
      for (let c = 0; c < cols; c++) out.push(ends([0, c], [rows - 1, c]));
    }
    if (grid === "holes") {
      out.push({ rect: [0, top, W, rows * cell], fill: "accent", opacity: 0.22 });
      for (let r = 0; r < rows; r++) for (let c = 0; c < cols; c++) out.push({ circle: [...centre(r, c), cell * 0.4], fill: "surface" });
    }
    for (const at of o.stars ?? []) out.push({ circle: [...centre(...at), cell * 0.09], fill: "muted" });
    out.push(...(o.under ?? []));
    const round = !["squares", "checker", "lines"].includes(grid);
    const mark = (at, fill, opacity) => (round ? out.push({ circle: [...centre(...at), cell * 0.48], fill, opacity }) : tint(at, fill, opacity));
    const edge = cell * 0.07;
    const outline = (at) => {
      const [y, x] = place(...at);
      out.push({ rect: [x * cell + edge / 2, top + y * cell + edge / 2, cell - edge, cell - edge], stroke: "accent", width: edge, radius: cell * 0.12, opacity: 0.85 });
    };
    for (const at of o.last ?? []) if (isBoardSquare(at)) round ? mark(at, "accent", 0.22) : outline(at);
    if (isBoardSquare(o.pick)) mark(o.pick, "accent", 0.45);
    if (isBoardSquare(o.alert)) out.push({ circle: [...centre(...o.alert), cell * 0.47], fill: "danger", opacity: 0.5 });
    const held = new Map();
    for (const p of o.pieces ?? []) {
      if (!isBoardSquare(p?.at)) continue;
      drawBoardPiece(out, ...centre(...p.at), cell, p);
      held.set(String(p.at), p);
    }
    const to = (o.last ?? []).at(-1);
    const bare = round && isBoardSquare(to) && held.get(String(to));
    if (bare && bare.label === undefined && !bare.shape) out.push({ circle: [...centre(...to), cell * 0.13], fill: "accent" });
    if (round && isBoardSquare(o.pick)) out.push({ circle: [...centre(...o.pick), cell * 0.47], stroke: "accent", width: cell * 0.06 });
    for (const at of o.hints ?? [])
      if (isBoardSquare(at))
        out.push(
          held.has(String(at))
            ? { circle: [...centre(...at), cell * 0.46], stroke: "text", opacity: 0.32, width: cell * 0.07 }
            : { circle: [...centre(...at), cell * 0.13], fill: "text", opacity: 0.24 },
        );
    out.push(...(o.over ?? []));
    const press =
      typeof o.press === "function"
        ? (p) => {
            if (!p || !Number.isFinite(p.x) || !Number.isFinite(p.y)) return;
            const [y, x] = [Math.floor((p.y - top) / cell), Math.floor(p.x / cell)];
            o.press(y >= 0 && y < rows && x >= 0 && x < cols ? place(y, x) : null, p);
          }
        : undefined;
    return g.draw({ width: W, height: H, shapes: out, press, ...(o.key ? { key: o.key } : {}) });
  };
  // Exposes the active locale for external widget libraries such as examples/widgets/board-games.js.
  Object.defineProperty(g, "__locale", { value: () => ctx.locale });
  Object.defineProperty(g, "__host", {
    value: (op, json) => {
      try {
        if (!ops[op]) fail(`Unknown op ${op}`);
        return encode({ ok: ops[op](parseJSON(json)) ?? null });
      } catch (error) {
        const where = regexExec(WIDGET_LINE_RE, toString(error?.stack ?? ""));
        return encode({ error: `${where ? `widget.js:${where[1]} ` : ""}${error?.message ?? error}` });
      }
    },
  });
})();
