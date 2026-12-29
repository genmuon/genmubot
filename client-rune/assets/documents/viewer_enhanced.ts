// Companion document reader enhancements (ES2022, zero external dependencies, strict CSP safe).
(() => {
  const payloadEl = document.getElementById("payload");
  const root = document.getElementById("document");
  if (!payloadEl || !root) return;

  /** @type {{ name: string, kind: string, data: string, labels: Record<string, string> }} */
  const payload = JSON.parse(payloadEl.textContent || "{}");

  const labels = payload.labels || {};
  const L = (key, fallback) =>
    Object.hasOwn(labels, key) && typeof labels[key] === "string" && labels[key]
      ? labels[key]
      : fallback;
  const fmt = (template, ...args) =>
    args.reduce((text, value, index) => text.replaceAll(`{${index}}`, String(value)), template);
  const scrollBehavior = () =>
    window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches
      ? "auto"
      : "smooth";

  const isMarkdown = payload.kind === "text" && /\.(md|markdown)$/i.test(payload.name || "");
  document.body.dataset.enhanced = "1";
  document.body.dataset.docKind = isMarkdown ? "markdown" : payload.kind || "text";

  const cleanups = [];
  const onCleanup = (fn) => cleanups.push(fn);
  window.addEventListener(
    "pagehide",
    () => {
      while (cleanups.length) {
        try {
          cleanups.pop()();
        } catch {
          // Ignore teardown errors on unload.
        }
      }
    },
    { once: true }
  );

  function el(tag, className = "", text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  }

  function iconSvg(paths) {
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    svg.setAttribute("viewBox", "0 0 16 16");
    svg.setAttribute("width", "14");
    svg.setAttribute("height", "14");
    svg.setAttribute("fill", "none");
    svg.setAttribute("stroke", "currentColor");
    svg.setAttribute("stroke-width", "1.6");
    svg.setAttribute("stroke-linecap", "round");
    svg.setAttribute("stroke-linejoin", "round");
    svg.setAttribute("aria-hidden", "true");
    for (const d of paths) {
      const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
      path.setAttribute("d", d);
      svg.append(path);
    }
    return svg;
  }

  const ICONS = {
    up: ["M3.5 10L8 5.5 12.5 10"],
    down: ["M3.5 6L8 10.5 12.5 6"],
    minus: ["M3.5 8h9"],
    plus: ["M8 3.5v9", "M3.5 8h9"],
    search: ["M7 11.5a4.5 4.5 0 1 1 0-9 4.5 4.5 0 0 1 0 9Z", "M10.5 10.5L13.5 13.5"],
    close: ["M4.5 4.5l7 7", "M11.5 4.5l-7 7"],
    toc: ["M3 4h10", "M3 8h7", "M3 12h9"],
    copy: ["M6 6h7v7H6Z", "M10 6V3H3v7h3"],
  };

  function toolButton({ label, text, icon, onClick }) {
    const btn = el("button", "ui-doc-btn");
    btn.type = "button";
    btn.title = label;
    btn.setAttribute("aria-label", label);
    if (icon) btn.append(iconSvg(icon));
    if (text !== undefined) btn.append(el("span", "", text));
    btn.addEventListener("click", onClick);
    return btn;
  }

  // The one place for a reader's keys: a small bar floating over the foot of the page.
  function floatTools(...parts) {
    const bar = el("div", "ui-doc-tools");
    bar.setAttribute("role", "toolbar");
    bar.append(...parts);
    document.body.append(bar);
    return bar;
  }

  function isTypingTarget(target) {
    return (
      target instanceof HTMLInputElement ||
      target instanceof HTMLTextAreaElement ||
      (target instanceof HTMLElement && target.isContentEditable)
    );
  }

  let toastTimer = 0;
  let toastEl = null;
  function showToast(message) {
    if (!toastEl) {
      toastEl = el("div", "ui-doc-toast");
      toastEl.setAttribute("role", "status");
      toastEl.setAttribute("aria-live", "polite");
      document.body.append(toastEl);
    }
    toastEl.textContent = message;
    toastEl.classList.add("is-visible");
    window.clearTimeout(toastTimer);
    toastTimer = window.setTimeout(() => {
      toastEl?.classList.remove("is-visible");
    }, 1500);
  }

  async function copyText(text) {
    const canUseClipboardApi =
      window.isSecureContext &&
      window.origin !== "null" &&
      navigator.clipboard &&
      typeof navigator.clipboard.writeText === "function";
    if (canUseClipboardApi) {
      try {
        await navigator.clipboard.writeText(text);
        return true;
      } catch {
        // Fallback below if Clipboard API rejects.
      }
    }
    try {
      const area = document.createElement("textarea");
      area.value = text;
      area.tabIndex = -1;
      area.setAttribute("aria-hidden", "true");
      area.style.position = "fixed";
      area.style.top = "0";
      area.style.left = "0";
      area.style.opacity = "0";
      area.style.pointerEvents = "none";
      document.body.append(area);
      area.focus({ preventScroll: true });
      area.setSelectionRange(0, text.length);
      const ok = document.execCommand("copy");
      area.remove();
      return ok;
    } catch {
      return false;
    }
  }

  // A magnifier that opens into a field. The arrows, the count and the filter's count show only
  // once something is typed.
  function createSearchBox({ placeholder, onQuery, onStep }) {
    const box = el("div", "ui-doc-search");
    const openBtn = toolButton({ label: placeholder, icon: ICONS.search, onClick: () => open() });
    const field = el("div", "ui-doc-search-field");
    field.hidden = true;
    const input = el("input", "ui-doc-search-input");
    input.type = "text";
    input.spellcheck = false;
    input.autocomplete = "off";
    input.placeholder = placeholder;
    input.setAttribute("aria-label", placeholder);
    const countEl = el("span", "ui-doc-search-count");

    let debounce = 0;
    const flushPendingQuery = () => {
      if (!debounce) return false;
      window.clearTimeout(debounce);
      debounce = 0;
      onQuery(input.value);
      return true;
    };
    const steppers = onStep
      ? [
          toolButton({
            label: L("prevMatch", "上一个"),
            icon: ICONS.up,
            onClick: () => {
              flushPendingQuery();
              onStep(-1);
            },
          }),
          toolButton({
            label: L("nextMatch", "下一个"),
            icon: ICONS.down,
            onClick: () => {
              if (!flushPendingQuery()) onStep(1);
            },
          }),
        ]
      : [];
    const closeBtn = toolButton({
      label: L("closeSearch", "关闭搜索"),
      icon: ICONS.close,
      onClick: () => close(),
    });
    field.append(iconSvg(ICONS.search), input, countEl, ...steppers, closeBtn);
    box.append(openBtn, field);

    function show(count, matched) {
      countEl.hidden = !count;
      countEl.textContent = count;
      countEl.classList.toggle("is-empty", !matched);
      for (const button of steppers) button.hidden = !matched;
    }
    show("", 0);

    function open() {
      openBtn.hidden = true;
      field.hidden = false;
      input.focus();
      input.select();
    }
    function close() {
      window.clearTimeout(debounce);
      debounce = 0;
      input.value = "";
      onQuery("");
      field.hidden = true;
      openBtn.hidden = false;
      openBtn.focus({ preventScroll: true });
    }

    input.addEventListener("input", () => {
      window.clearTimeout(debounce);
      debounce = window.setTimeout(flushPendingQuery, 100);
    });
    input.addEventListener("keydown", (event) => {
      if (event.isComposing || event.keyCode === 229) return;
      if (event.key === "Enter") {
        const flushed = flushPendingQuery();
        if (onStep) {
          event.preventDefault();
          // Flushing a pending query already activates match 0; step immediately on Shift+Enter or once settled.
          if (!flushed || event.shiftKey) onStep(event.shiftKey ? -1 : 1);
        }
      } else if (event.key === "Escape") {
        event.preventDefault();
        close();
      }
    });

    const onKey = (event) => {
      if ((event.metaKey || event.ctrlKey) && !event.altKey && event.key.toLowerCase() === "f") {
        event.preventDefault();
        open();
      }
    };
    window.addEventListener("keydown", onKey);
    onCleanup(() => {
      window.clearTimeout(debounce);
      window.removeEventListener("keydown", onKey);
    });

    const said = (count, total) => (total ? count : L("noMatches", "无匹配"));
    return {
      el: box,
      setStatus(activeIndex, total, hasQuery) {
        show(hasQuery ? said(activeIndex >= 0 ? `${activeIndex + 1} / ${total}` : `${total}`, total) : "", total);
      },
      setFilterStatus(matched, total, hasQuery) {
        show(hasQuery ? said(`${matched} / ${total}`, matched) : "", matched);
      },
    };
  }

  /** The search box of a reader whose words are all on the page. */
  function pageSearch(container) {
    const finder = createDomFinder(container);
    const shown = (res) => searchBox.setStatus(res.active, res.total, res.hasQuery);
    const searchBox = createSearchBox({
      placeholder: L("findPlaceholder", "查找…"),
      onQuery: (query) => shown(finder.find(query)),
      onStep: (delta) => shown(finder.step(delta)),
    });
    return searchBox.el;
  }

  // Reusable DOM text-node highlighter for Word, Markdown, and Code views.
  function createDomFinder(container) {
    /** @type {HTMLElement[]} */
    let marks = [];
    let active = -1;

    function clear() {
      const parents = new Set();
      for (const mark of marks) {
        const parent = mark.parentNode;
        if (!parent) continue;
        parent.replaceChild(document.createTextNode(mark.textContent || ""), mark);
        parents.add(parent);
      }
      for (const parent of parents) {
        parent.normalize();
      }
      marks = [];
      active = -1;
    }

    function activate(index) {
      if (!marks.length) return -1;
      if (active >= 0 && marks[active]) marks[active].classList.remove("is-active");
      active = ((index % marks.length) + marks.length) % marks.length;
      const target = marks[active];
      target.classList.add("is-active");
      target.scrollIntoView({ behavior: scrollBehavior(), block: "center", inline: "nearest" });
      return active;
    }

    function find(rawQuery) {
      clear();
      const query = rawQuery.trim();
      if (!query) return { active: -1, total: 0, hasQuery: false };
      const needle = query.toLowerCase();
      const walker = document.createTreeWalker(container, NodeFilter.SHOW_TEXT, {
        acceptNode(node) {
          if (!node.nodeValue || !node.nodeValue.trim()) return NodeFilter.FILTER_REJECT;
          const parent = node.parentElement;
          if (!parent) return NodeFilter.FILTER_REJECT;
          if (parent.closest(".ui-slide-bullet, script, style")) {
            return NodeFilter.FILTER_REJECT;
          }
          return NodeFilter.FILTER_ACCEPT;
        },
      });
      /** @type {Text[]} */
      const nodes = [];
      let current;
      while ((current = walker.nextNode())) nodes.push(current);

      const MAX_HITS = 1500;
      for (const textNode of nodes) {
        if (marks.length >= MAX_HITS) break;
        const text = textNode.nodeValue || "";
        const lower = text.toLowerCase();
        let pos = lower.indexOf(needle);
        if (pos === -1) continue;
        const frag = document.createDocumentFragment();
        let last = 0;
        while (pos !== -1 && marks.length < MAX_HITS) {
          if (pos > last) frag.append(document.createTextNode(text.slice(last, pos)));
          const mark = el("mark", "ui-find-hit", text.slice(pos, pos + query.length));
          frag.append(mark);
          marks.push(mark);
          last = pos + query.length;
          pos = lower.indexOf(needle, last);
        }
        if (last < text.length) frag.append(document.createTextNode(text.slice(last)));
        textNode.parentNode?.replaceChild(frag, textNode);
      }

      if (marks.length) activate(0);
      return { active, total: marks.length, hasQuery: true };
    }

    function step(delta) {
      if (!marks.length) return { active: -1, total: 0, hasQuery: true };
      activate(active + delta);
      return { active, total: marks.length, hasQuery: true };
    }

    return { find, step };
  }

  // =========================================================================
  // 1. PDF READER
  // =========================================================================
  const unpack = (base64) => Uint8Array.from(atob(base64), (c) => c.charCodeAt(0));

  class Carried {
    static cmaps;
    async fetch({ kind, filename }) {
      if (!Carried.cmaps) {
        const node = document.getElementById("pdf-cmaps");
        Carried.cmaps = JSON.parse(node?.textContent || "{}");
      }
      const cmapName = typeof filename === "string" ? filename.replace(/\.bcmap$/, "") : "";
      const packed =
        kind === "cMapUrl" &&
        cmapName &&
        Object.hasOwn(Carried.cmaps, cmapName) &&
        Carried.cmaps[cmapName];
      if (!packed) throw new Error(`Not carried: ${filename}`);
      return unpack(packed);
    }
  }

  function failDocument() {
    root.replaceChildren(el("p", "ui-error", L("failed", "打不开这个文件")));
    root.dataset.state = "failed";
  }

  const MAX_PDF_CANVAS_PIXELS = 16_000_000;
  const MAX_PDF_CANVAS_DIM = 4096;
  const MAX_PDF_MATCHES = 1500;

  async function runPdfReader() {
    const pdfjs = globalThis.pdfjs;
    if (!pdfjs) return failDocument();

    root.replaceChildren(el("p", "ui-note ui-pdf-status", L("rendering", "正在渲染…")));

    const bytes = unpack(payload.data || "");
    payload.data = "";
    payloadEl.textContent = "";
    const job = pdfjs.getDocument({
      data: bytes,
      useWorkerFetch: false,
      enableXfa: false,
      useSystemFonts: false,
      BinaryDataFactory: Carried,
      cMapPacked: true,
      useWasm: false,
    });

    let destroyed = false;
    const activeTasks = new Set();
    const renderWaiters = [];
    onCleanup(() => {
      destroyed = true;
      for (const task of activeTasks) {
        try {
          task.cancel();
        } catch {
          // Ignore cancellation errors.
        }
      }
      activeTasks.clear();
      for (const waiter of renderWaiters.splice(0)) {
        waiter.resolve(false);
      }
      void job.destroy();
    });

    const doc = await job.promise;
    if (destroyed) return;

    const totalPages = doc.numPages;
    const ZOOM_STEPS = [0.5, 0.67, 0.75, 0.85, 1.0, 1.15, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];
    let currentPage = 1;
    let fitMode = true;
    let zoomFactor = 1.0;

    const pageInput = el("input", "ui-doc-page-input");
    pageInput.type = "text";
    pageInput.inputMode = "numeric";
    pageInput.style.width = `${String(totalPages).length + 2}ch`;
    const pages = el("label", "ui-doc-pages");
    pages.append(pageInput, el("span", "", `/ ${totalPages}`));
    pages.hidden = totalPages < 2;

    const zoomOutBtn = toolButton({
      label: L("zoomOut", "缩小视图"),
      icon: ICONS.minus,
      onClick: () => stepZoom(-1),
    });
    const zoomReadout = toolButton({
      label: L("fitWidth", "适应宽度"),
      text: "100%",
      onClick: () => setFitMode(),
    });
    zoomReadout.classList.add("ui-doc-zoom");
    const zoomInBtn = toolButton({
      label: L("zoomIn", "放大视图"),
      icon: ICONS.plus,
      onClick: () => stepZoom(1),
    });

    const searchBox = createSearchBox({
      placeholder: L("findPlaceholder", "查找…"),
      onQuery: (query) => void runPdfSearch(query),
      onStep: (delta) => stepPdfMatch(delta),
    });

    const scroller = el("div", "ui-pdf-scroller");
    const stage = el("div", "ui-pdf-stage");
    scroller.append(stage);

    const shell = el("div", "ui-pdf-shell");
    shell.append(scroller);

    // Offscreen canvas for fast text-layer scaleX calibration (zero DOM reflow).
    const measureCanvas = document.createElement("canvas");
    const measureCtx = measureCanvas.getContext("2d");

    // Selection follows the letters on the page and copies as paragraphs. The window scrolls the
    // pages; only a zoomed page scrolls sideways, inside `scroller`.
    const windowScroll = document.scrollingElement || document.documentElement;
    const viewport = {
      ownerDocument: document,
      addEventListener: (type, listener, options) =>
        document.addEventListener(type, listener, { ...options, capture: true }),
      getBoundingClientRect: () => new DOMRect(0, 0, window.innerWidth, window.innerHeight),
      get clientWidth() {
        return window.innerWidth;
      },
      get clientHeight() {
        return window.innerHeight;
      },
      get scrollHeight() {
        return windowScroll.scrollHeight;
      },
      get scrollTop() {
        return windowScroll.scrollTop;
      },
      set scrollTop(value) {
        windowScroll.scrollTop = value;
      },
      get scrollLeft() {
        return scroller.scrollLeft;
      },
      set scrollLeft(value) {
        scroller.scrollLeft = value;
      },
    };
    const { buildPageLayoutFromTextContent, createPdfSelection } = globalThis.textglide;
    const selection = createPdfSelection({
      scroller: viewport,
      container: scroller,
      pageCount: totalPages,
      // Pages the selection covers without their being on screen.
      loadPageLayout: async (num) => {
        const pageObj = await doc.getPage(num);
        const textContent = await pageObj.getTextContent();
        return buildPageLayoutFromTextContent(num, textContent, pageObj.getViewport({ scale: 1 }));
      },
    });
    onCleanup(() => selection.destroy());
    // Stands in for the items that have no span, so spans and items stay paired.
    const noSpan = document.createElement("span");

    /** @type {Array<{
     *   num: number,
     *   pageEl: HTMLElement,
     *   canvas: HTMLCanvasElement,
     *   textLayer: HTMLElement,
     *   pageObj: any,
     *   baseWidth: number,
     *   baseHeight: number,
     *   renderKey: string,
     *   renderedKey: string,
     *   renderTask: any,
     *   renderPromise: Promise<void> | null,
     *   queuedPromise: Promise<void> | null,
     *   queuedForce: boolean,
     *   rendering: boolean,
     *   visible: boolean,
     *   near: boolean,
     *   textContent: any,
     *   textSpans: Array<{ span: HTMLElement, text: string } | null>,
     *   releaseSelection: (() => void) | null,
     * }>} */
    const slots = [];

    for (let num = 1; num <= totalPages; num++) {
      const pageEl = el("div", "ui-filepaper ui-pdf-page is-loading");
      pageEl.dataset.page = String(num);
      pageEl.style.aspectRatio = "1 / 1.41421356";

      const canvas = el("canvas");
      const textLayer = el("div", "ui-pdf-textlayer");
      pageEl.append(canvas, textLayer);
      stage.append(pageEl);
      slots.push({
        num,
        pageEl,
        canvas,
        textLayer,
        pageObj: null,
        baseWidth: 0,
        baseHeight: 0,
        renderKey: "",
        renderedKey: "",
        renderTask: null,
        renderPromise: null,
        queuedPromise: null,
        queuedForce: false,
        rendering: false,
        visible: false,
        near: false,
        textContent: null,
        textSpans: [],
        releaseSelection: null,
      });
    }

    root.replaceChildren(shell);
    root.dataset.state = "ready";
    floatTools(pages, zoomOutBtn, zoomReadout, zoomInBtn, searchBox.el).classList.add("ui-pdf-toolbar");

    function updateNavUi() {
      if (document.activeElement !== pageInput) {
        pageInput.value = String(currentPage);
      }
      pageInput.setAttribute(
        "aria-label",
        fmt(L("pageIndicator", "第 {0} / {1} 页"), currentPage, totalPages)
      );
    }

    function updateZoomUi() {
      zoomReadout.firstChild.textContent = `${Math.round(zoomFactor * 100)}%`;
      zoomOutBtn.disabled = !fitMode && zoomFactor <= ZOOM_STEPS[0] + 0.001;
      zoomInBtn.disabled = zoomFactor >= ZOOM_STEPS[ZOOM_STEPS.length - 1] - 0.001;
      zoomReadout.disabled = fitMode;
      stage.classList.toggle("is-zoomed", !fitMode);
    }

    function availableWidth() {
      const raw = scroller.clientWidth || root.clientWidth || window.innerWidth - 48;
      return Math.max(320, Math.min(raw, 1080));
    }

    function targetDisplayWidth() {
      const fitW = availableWidth();
      return fitMode ? fitW : Math.max(240, Math.round(fitW * zoomFactor));
    }

    function applyPlaceholderSize(slot) {
      const displayW = targetDisplayWidth();
      slot.pageEl.style.width = `${displayW}px`;
      if (slot.baseWidth > 0 && slot.baseHeight > 0) {
        const displayH = (displayW * slot.baseHeight) / slot.baseWidth;
        slot.pageEl.style.height = `${displayH}px`;
        slot.pageEl.style.aspectRatio = String(slot.baseWidth / slot.baseHeight);
      } else {
        slot.pageEl.style.height = "";
      }
    }

    async function ensurePage(slot) {
      if (slot.pageObj) return slot.pageObj;
      const pageObj = await doc.getPage(slot.num);
      const vp = pageObj.getViewport({ scale: 1 });
      slot.pageObj = pageObj;
      slot.baseWidth = vp.width;
      slot.baseHeight = vp.height;
      return pageObj;
    }

    async function ensureTextContent(slot) {
      if (slot.textContent) return slot.textContent;
      const pageObj = await ensurePage(slot);
      slot.textContent = await pageObj.getTextContent();
      return slot.textContent;
    }

    // Search state
    let searchQuery = "";
    let searchToken = 0;
    /** @type {Array<{ pageNum: number, itemIdx: number, start: number, end: number, idx: number }>} */
    let pdfMatches = [];
    /** @type {Map<number, Array<{ pageNum: number, itemIdx: number, start: number, end: number, idx: number }>>} */
    let pdfMatchesByPage = new Map();
    let activeMatchIdx = -1;

    /** Hands the page's current text to the selection; call again whenever its text nodes change. */
    function registerSelection(slot) {
      slot.releaseSelection = selection.registerPage({
        page: slot.num,
        pageElement: slot.pageEl,
        textLayer: slot.textLayer,
        canvas: slot.canvas,
        items: slot.textContent.items,
        styles: slot.textContent.styles,
        textDivs: slot.textSpans.map((entry) => (entry ? entry.span : noSpan)),
      });
    }

    function applyHighlightsToSlot(slot, redrawn = false) {
      if (!slot.textSpans.length) return;
      if (updateHighlights(slot) || redrawn) registerSelection(slot);
    }

    /** Returns whether any text node was replaced. */
    function updateHighlights(slot) {
      let replaced = false;
      const pageMatches = searchQuery ? pdfMatchesByPage.get(slot.num) || [] : [];
      if (!pageMatches.length) {
        for (let i = 0; i < slot.textSpans.length; i++) {
          const entry = slot.textSpans[i];
          if (entry && entry.span.firstElementChild) {
            entry.span.textContent = entry.text;
            replaced = true;
          }
        }
        return replaced;
      }
      /** @type {Map<number, Array<{ start: number, end: number, idx: number }>>} */
      const byItem = new Map();
      for (const m of pageMatches) {
        let list = byItem.get(m.itemIdx);
        if (!list) {
          list = [];
          byItem.set(m.itemIdx, list);
        }
        list.push(m);
      }

      for (let i = 0; i < slot.textSpans.length; i++) {
        const entry = slot.textSpans[i];
        if (!entry) continue;
        const hits = byItem.get(i);
        if (!hits || !hits.length) {
          if (entry.span.firstElementChild) {
            entry.span.textContent = entry.text;
            replaced = true;
          }
          continue;
        }
        const frag = document.createDocumentFragment();
        let cursor = 0;
        for (const hit of hits) {
          if (hit.start > cursor) {
            frag.append(document.createTextNode(entry.text.slice(cursor, hit.start)));
          }
          const mark = el(
            "mark",
            `ui-pdf-hit${hit.idx === activeMatchIdx ? " is-active" : ""}`,
            entry.text.slice(hit.start, hit.end)
          );
          mark.dataset.matchIdx = String(hit.idx);
          frag.append(mark);
          cursor = hit.end;
        }
        if (cursor < entry.text.length) {
          frag.append(document.createTextNode(entry.text.slice(cursor)));
        }
        entry.span.replaceChildren(frag);
        replaced = true;
      }
      return replaced;
    }

    function renderTextLayer(slot, cssViewport, textContent) {
      const frag = document.createDocumentFragment();
      const spans = [];
      const styles = textContent.styles || {};

      for (const item of textContent.items) {
        if (!item || typeof item.str !== "string" || !item.str.length) {
          spans.push(null);
          continue;
        }
        const tx = pdfjs.Util.transform(cssViewport.transform, item.transform);
        const fontHeight = Math.hypot(tx[2], tx[3]) || Math.hypot(tx[0], tx[1]) || 12;
        const angle = Math.atan2(tx[1], tx[0]);
        const styleEntry =
          typeof item.fontName === "string" && Object.hasOwn(styles, item.fontName)
            ? styles[item.fontName]
            : null;
        const fontFamily = (styleEntry && styleEntry.fontFamily) || "sans-serif";

        const span = document.createElement("span");
        span.textContent = item.str;
        // The span's corner is one ascent off the baseline, square to the way the text runs.
        const ascent = fontHeight * 0.88;
        span.style.left = `${tx[4] + ascent * Math.sin(angle)}px`;
        span.style.top = `${tx[5] - ascent * Math.cos(angle)}px`;
        span.style.fontSize = `${fontHeight}px`;
        span.style.fontFamily = fontFamily;

        // Read by the selection: how the text is turned on the upright page.
        const turned = (angle * 180) / Math.PI - cssViewport.rotation;
        if (Math.abs(turned) > 0.05) span.style.setProperty("--rotate", `${turned}deg`);

        const transforms = [];
        if (Math.abs(angle) > 0.001) {
          transforms.push(`rotate(${angle}rad)`);
        }
        if (measureCtx && item.width > 0) {
          measureCtx.font = `${fontHeight}px ${fontFamily}`;
          const measured = measureCtx.measureText(item.str).width;
          const targetWidth = item.width * cssViewport.scale;
          if (measured > 0 && targetWidth > 0) {
            const scaleX = Math.max(0.25, Math.min(4, targetWidth / measured));
            if (Math.abs(scaleX - 1) > 0.015) {
              transforms.push(`scaleX(${scaleX.toFixed(4)})`);
            }
          }
        }
        if (transforms.length) {
          span.style.transform = transforms.join(" ");
        }
        frag.append(span);
        spans.push({ span, text: item.str });
      }

      slot.textLayer.dataset.mainRotation = String(cssViewport.rotation);
      slot.textLayer.replaceChildren(frag);
      slot.textSpans = spans;
      applyHighlightsToSlot(slot, true);
    }

    const MAX_CONCURRENT_PDF_RENDERS = 2;
    let activeRenderSlots = 0;

    function computeRenderKey(slot, displayW) {
      if (!(slot.baseWidth > 0 && slot.baseHeight > 0)) return null;
      const cssScale = displayW / slot.baseWidth;
      const cssW = slot.baseWidth * cssScale;
      const cssH = slot.baseHeight * cssScale;
      const rawDpr = Math.min(window.devicePixelRatio || 1, 2.5);
      const maxDimScale = MAX_PDF_CANVAS_DIM / Math.max(1, cssW, cssH);
      const maxAreaScale = Math.sqrt(MAX_PDF_CANVAS_PIXELS / Math.max(1, cssW * cssH));
      const effectiveDpr = Math.min(rawDpr, maxDimScale, maxAreaScale);
      const canvasW = Math.max(1, Math.min(MAX_PDF_CANVAS_DIM, Math.round(cssW * effectiveDpr)));
      const canvasH = Math.max(1, Math.min(MAX_PDF_CANVAS_DIM, Math.round(cssH * effectiveDpr)));
      return `${Math.round(displayW)}@${canvasW}x${canvasH}`;
    }

    function promoteQueuedRender(slot) {
      if (!slot.visible) return;
      const idx = renderWaiters.findIndex((entry) => entry.slot === slot);
      if (idx > 0) {
        const [entry] = renderWaiters.splice(idx, 1);
        renderWaiters.unshift(entry);
      }
    }

    function acquireRenderSlot(slot) {
      if (activeRenderSlots < MAX_CONCURRENT_PDF_RENDERS) {
        activeRenderSlots += 1;
        return Promise.resolve(true);
      }
      return new Promise((resolve) => {
        const entry = { slot, resolve };
        if (slot.visible) {
          renderWaiters.unshift(entry);
        } else {
          renderWaiters.push(entry);
        }
      });
    }

    function releaseRenderSlot() {
      activeRenderSlots = Math.max(0, activeRenderSlots - 1);
      while (activeRenderSlots < MAX_CONCURRENT_PDF_RENDERS && renderWaiters.length) {
        const next = renderWaiters.shift();
        activeRenderSlots += 1;
        next.resolve(true);
      }
    }

    function slotHasResources(slot) {
      return (
        slot.canvas.width !== 0 ||
        slot.rendering ||
        slot.textSpans.length > 0 ||
        slot.pageObj !== null
      );
    }

    function evictSlot(slot) {
      if (slot.renderTask) {
        try {
          slot.renderTask.cancel();
        } catch {
          // Ignore cancellation errors.
        }
        slot.renderTask = null;
      }
      slot.renderPromise = null;
      slot.rendering = false;
      slot.renderKey = "";
      slot.renderedKey = "";
      delete slot.canvas.dataset.painted;
      if (slot.canvas.width !== 0 || slot.canvas.height !== 0) {
        slot.canvas.width = 0;
        slot.canvas.height = 0;
      }
      slot.releaseSelection?.();
      slot.releaseSelection = null;
      if (slot.textSpans.length || slot.textLayer.childNodes.length) {
        slot.textLayer.replaceChildren();
        slot.textSpans = [];
      }
      // Release PDFPageProxy decoded operator lists and images (keeping cached baseWidth/baseHeight).
      if (slot.pageObj) {
        try {
          slot.pageObj.cleanup();
        } catch {
          // Ignore pdf.js cleanup errors on already-cleaned pages.
        }
        slot.pageObj = null;
      }
      if (!searchQuery) {
        slot.textContent = null;
      }
      slot.pageEl.classList.add("is-loading");
    }

    function renderSlot(slot, force = false) {
      if (destroyed) return Promise.resolve();
      const preKey = computeRenderKey(slot, targetDisplayWidth());
      if (!force) {
        if (slot.renderPromise && (preKey === null || slot.renderKey === preKey)) {
          return slot.renderPromise;
        }
        if (
          preKey !== null &&
          slot.renderedKey === preKey &&
          slot.canvas.dataset.painted === "true"
        ) {
          applyHighlightsToSlot(slot);
          return Promise.resolve();
        }
      }
      if (slot.renderTask && (force || (preKey !== null && slot.renderKey !== preKey))) {
        try {
          slot.renderTask.cancel();
        } catch {
          // Ignore cancellation errors.
        }
        slot.renderTask = null;
      }
      if (slot.queuedPromise) {
        slot.queuedForce = slot.queuedForce || force;
        promoteQueuedRender(slot);
        return slot.queuedPromise;
      }

      slot.queuedForce = force;
      const queuedRun = (async () => {
        let existingPromise = null;
        const acquired = await acquireRenderSlot(slot);
        try {
          let effectiveForce = force || slot.queuedForce;
          if (!acquired || destroyed || (!slot.visible && !slot.near && !effectiveForce)) return;
          const pageObj = await ensurePage(slot);
          effectiveForce = force || slot.queuedForce;
          if (destroyed || (!slot.visible && !slot.near && !effectiveForce)) return;

          const displayW = targetDisplayWidth();
          const cssScale = displayW / slot.baseWidth;
          const cssViewport = pageObj.getViewport({ scale: cssScale });

          const rawDpr = Math.min(window.devicePixelRatio || 1, 2.5);
          const maxDimScale =
            MAX_PDF_CANVAS_DIM / Math.max(1, cssViewport.width, cssViewport.height);
          const maxAreaScale = Math.sqrt(
            MAX_PDF_CANVAS_PIXELS / Math.max(1, cssViewport.width * cssViewport.height)
          );
          const effectiveDpr = Math.min(rawDpr, maxDimScale, maxAreaScale);
          const renderViewport = pageObj.getViewport({ scale: cssScale * effectiveDpr });
          const canvasW = Math.max(
            1,
            Math.min(MAX_PDF_CANVAS_DIM, Math.round(renderViewport.width))
          );
          const canvasH = Math.max(
            1,
            Math.min(MAX_PDF_CANVAS_DIM, Math.round(renderViewport.height))
          );
          const key = `${Math.round(displayW)}@${canvasW}x${canvasH}`;
          applyPlaceholderSize(slot);

          if (!effectiveForce && slot.renderKey === key) {
            if (slot.renderPromise) {
              existingPromise = slot.renderPromise;
              return;
            }
            if (slot.renderedKey === key && slot.canvas.dataset.painted === "true") {
              applyHighlightsToSlot(slot);
              return;
            }
          }

          if (slot.renderTask) {
            try {
              slot.renderTask.cancel();
            } catch {
              // Ignore cancellation errors.
            }
            slot.renderTask = null;
          }

          if (slot.queuedPromise === queuedRun) {
            slot.queuedPromise = null;
            slot.queuedForce = false;
          }

          slot.rendering = true;
          slot.renderKey = key;
          slot.renderedKey = "";
          delete slot.canvas.dataset.painted;

          const run = (async () => {
            slot.canvas.width = canvasW;
            slot.canvas.height = canvasH;
            const ctx = slot.canvas.getContext("2d");
            if (!ctx) return;

            const task = pageObj.render({ canvasContext: ctx, viewport: renderViewport });
            slot.renderTask = task;
            activeTasks.add(task);

            let painted = false;
            try {
              await task.promise;
              if (destroyed || slot.renderTask !== task || slot.renderPromise !== run) return;
              slot.canvas.dataset.painted = "true";
              slot.pageEl.classList.remove("is-loading");
              painted = true;
            } catch (err) {
              if (err && err.name === "RenderingCancelledException") return;
              throw err;
            } finally {
              activeTasks.delete(task);
              if (slot.renderTask === task) {
                slot.renderTask = null;
              }
            }

            if (!painted || destroyed || slot.renderPromise !== run || slot.renderKey !== key) {
              return;
            }

            // Render transparent selectable text layer over the painted canvas.
            try {
              const textContent = await ensureTextContent(slot);
              if (destroyed || slot.renderPromise !== run || slot.renderKey !== key) return;
              renderTextLayer(slot, cssViewport, textContent);
            } catch {
              // Keep painted canvas even if text extraction fails on a malformed page.
            }
            if (!destroyed && slot.renderPromise === run && slot.renderKey === key) {
              slot.renderedKey = key;
            }
          })();

          slot.renderPromise = run;
          try {
            await run;
          } finally {
            if (slot.renderPromise === run) {
              slot.renderPromise = null;
              slot.rendering = false;
                    }
          }
        } finally {
          if (slot.queuedPromise === queuedRun) {
            slot.queuedPromise = null;
            slot.queuedForce = false;
          }
          if (acquired) {
            releaseRenderSlot();
          }
        }
        if (existingPromise) {
          return existingPromise;
        }
      })();

      slot.queuedPromise = queuedRun;
      return queuedRun;
    }

    function rerenderVisible() {
      for (const slot of slots) {
        applyPlaceholderSize(slot);
        slot.renderedKey = "";
        delete slot.canvas.dataset.painted;
        if (slot.visible) {
          void renderSlot(slot).catch(() => {});
        } else if (!slot.near && slotHasResources(slot)) {
          evictSlot(slot);
        }
      }
    }

    function setZoom(nextZoom) {
      const clamped = Math.max(ZOOM_STEPS[0], Math.min(ZOOM_STEPS[ZOOM_STEPS.length - 1], nextZoom));
      fitMode = false;
      zoomFactor = clamped;
      updateZoomUi();
      rerenderVisible();
    }

    function setFitMode() {
      fitMode = true;
      zoomFactor = 1.0;
      updateZoomUi();
      rerenderVisible();
    }

    function stepZoom(direction) {
      if (direction > 0) {
        const next = ZOOM_STEPS.find((step) => step > zoomFactor + 0.01) ?? ZOOM_STEPS[ZOOM_STEPS.length - 1];
        setZoom(next);
      } else {
        const prev = [...ZOOM_STEPS].reverse().find((step) => step < zoomFactor - 0.01) ?? ZOOM_STEPS[0];
        setZoom(prev);
      }
    }

    function jumpToPage(pageNum, smooth = true) {
      const clamped = Math.max(1, Math.min(totalPages, Math.round(pageNum)));
      currentPage = clamped;
      updateNavUi();
      const slot = slots[clamped - 1];
      if (!slot) return;
      slot.visible = true;
      void renderSlot(slot).catch(() => {});
      slot.pageEl.scrollIntoView({ behavior: smooth ? scrollBehavior() : "auto", block: "start" });
    }

    async function focusPdfMatch(index) {
      if (!pdfMatches.length) return;
      const token = searchToken;
      const prevIdx = activeMatchIdx;
      const targetIdx = ((index % pdfMatches.length) + pdfMatches.length) % pdfMatches.length;
      activeMatchIdx = targetIdx;
      searchBox.setStatus(activeMatchIdx, pdfMatches.length, Boolean(searchQuery));

      const pagesToUpdate = new Set();
      if (prevIdx >= 0 && pdfMatches[prevIdx]) {
        pagesToUpdate.add(pdfMatches[prevIdx].pageNum);
      }
      const match = pdfMatches[targetIdx];
      if (!match) return;
      pagesToUpdate.add(match.pageNum);
      for (const pageNum of pagesToUpdate) {
        const targetSlot = slots[pageNum - 1];
        if (targetSlot && targetSlot.textSpans.length) applyHighlightsToSlot(targetSlot);
      }

      const slot = slots[match.pageNum - 1];
      if (!slot) return;
      currentPage = match.pageNum;
      updateNavUi();
      slot.visible = true;
      await renderSlot(slot);
      if (destroyed || token !== searchToken || activeMatchIdx !== targetIdx) return;
      if (slot.textSpans.length) applyHighlightsToSlot(slot);
      const activeMark = slot.textLayer.querySelector(`mark.ui-pdf-hit[data-match-idx="${targetIdx}"]`);
      if (activeMark) {
        activeMark.scrollIntoView({ behavior: scrollBehavior(), block: "center", inline: "nearest" });
      } else {
        slot.pageEl.scrollIntoView({ behavior: scrollBehavior(), block: "center" });
      }
    }

    function stepPdfMatch(delta) {
      if (!pdfMatches.length) return;
      void focusPdfMatch(activeMatchIdx + delta);
    }

    async function runPdfSearch(rawQuery) {
      const token = ++searchToken;
      searchQuery = rawQuery.trim();
      pdfMatches = [];
      pdfMatchesByPage = new Map();
      activeMatchIdx = -1;

      for (const slot of slots) {
        if (slot.textSpans.length) applyHighlightsToSlot(slot);
      }

      if (!searchQuery) {
        searchBox.setStatus(-1, 0, false);
        return;
      }

      const needle = searchQuery.toLowerCase();
      let jumped = false;
      for (const slot of slots) {
        if (destroyed || token !== searchToken) return;
        if (pdfMatches.length >= MAX_PDF_MATCHES) break;
        let textContent;
        try {
          textContent = await ensureTextContent(slot);
        } catch {
          continue;
        }
        if (destroyed || token !== searchToken) return;

        let pageList = null;
        const items = textContent.items || [];
        for (let itemIdx = 0; itemIdx < items.length && pdfMatches.length < MAX_PDF_MATCHES; itemIdx++) {
          const str = items[itemIdx]?.str;
          if (!str) continue;
          const lower = str.toLowerCase();
          let at = lower.indexOf(needle);
          while (at !== -1 && pdfMatches.length < MAX_PDF_MATCHES) {
            const match = {
              pageNum: slot.num,
              itemIdx,
              start: at,
              end: at + searchQuery.length,
              idx: pdfMatches.length,
            };
            pdfMatches.push(match);
            if (!pageList) {
              pageList = [];
              pdfMatchesByPage.set(slot.num, pageList);
            }
            pageList.push(match);
            at = lower.indexOf(needle, at + Math.max(1, needle.length));
          }
        }

        if (pageList) {
          if (!jumped) {
            jumped = true;
            activeMatchIdx = 0;
            searchBox.setStatus(activeMatchIdx, pdfMatches.length, true);
            if (slot.textSpans.length) applyHighlightsToSlot(slot);
            void focusPdfMatch(0);
          } else {
            searchBox.setStatus(activeMatchIdx, pdfMatches.length, true);
            if (slot.textSpans.length) applyHighlightsToSlot(slot);
          }
        }
        if (slot.num % 4 === 0) {
          await new Promise((resolve) => window.setTimeout(resolve, 0));
        }
      }

      if (destroyed || token !== searchToken) return;
      searchBox.setStatus(activeMatchIdx, pdfMatches.length, true);
    }

    // Input handlers
    const commitPageInput = () => {
      const parsed = Number.parseInt(pageInput.value.trim(), 10);
      if (Number.isFinite(parsed)) {
        jumpToPage(parsed);
      } else {
        pageInput.value = String(currentPage);
      }
    };
    pageInput.addEventListener("keydown", (event) => {
      if (event.isComposing || event.keyCode === 229) return;
      if (event.key === "Enter") {
        event.preventDefault();
        commitPageInput();
        pageInput.blur();
      } else if (event.key === "Escape") {
        pageInput.value = String(currentPage);
        pageInput.blur();
      }
    });
    pageInput.addEventListener("blur", commitPageInput);

    // Keyboard shortcuts
    const onKeyDown = (event) => {
      if (event.metaKey || event.ctrlKey) {
        if (event.key === "=" || event.key === "+") {
          event.preventDefault();
          stepZoom(1);
          return;
        }
        if (event.key === "-") {
          event.preventDefault();
          stepZoom(-1);
          return;
        }
        if (event.key === "0") {
          event.preventDefault();
          setFitMode();
          return;
        }
      }
      if (isTypingTarget(event.target)) return;
      if (event.key === "PageDown" || (event.altKey && event.key === "ArrowRight")) {
        event.preventDefault();
        jumpToPage(currentPage + 1);
      } else if (event.key === "PageUp" || (event.altKey && event.key === "ArrowLeft")) {
        event.preventDefault();
        jumpToPage(currentPage - 1);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    onCleanup(() => window.removeEventListener("keydown", onKeyDown));

    // Lazy rendering & far-off-screen canvas eviction observers
    const renderObserver = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          const num = Number(entry.target.dataset.page);
          const slot = slots[num - 1];
          if (!slot) continue;
          slot.visible = entry.isIntersecting;
          if (entry.isIntersecting) {
            void renderSlot(slot).catch(() => {});
          } else if (!slot.near && slotHasResources(slot)) {
            evictSlot(slot);
          }
        }
      },
      { rootMargin: "500px 0px" }
    );

    const keepObserver = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          const num = Number(entry.target.dataset.page);
          const slot = slots[num - 1];
          if (!slot) continue;
          slot.near = entry.isIntersecting;
          if (!entry.isIntersecting && !slot.visible && slotHasResources(slot)) {
            evictSlot(slot);
          }
        }
      },
      { rootMargin: "2000px 0px" }
    );

    // Active page tracker observer
    const ratios = new Map();
    const activeObserver = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          ratios.set(Number(entry.target.dataset.page), entry.intersectionRatio);
        }
        let bestPage = currentPage;
        let bestRatio = 0;
        for (const [pageNum, ratio] of ratios.entries()) {
          if (ratio > bestRatio) {
            bestRatio = ratio;
            bestPage = pageNum;
          }
        }
        if (bestRatio > 0 && bestPage !== currentPage) {
          currentPage = bestPage;
          updateNavUi();
        }
      },
      { threshold: [0, 0.25, 0.5, 0.75, 1] }
    );

    for (const slot of slots) {
      applyPlaceholderSize(slot);
      renderObserver.observe(slot.pageEl);
      keepObserver.observe(slot.pageEl);
      activeObserver.observe(slot.pageEl);
    }

    // ResizeObserver for crisp re-rendering on window/container resize
    let lastStageWidth = availableWidth();
    let resizeTimer = 0;
    const resizeObserver = new ResizeObserver(() => {
      const nextWidth = availableWidth();
      if (Math.abs(nextWidth - lastStageWidth) < 2) return;
      lastStageWidth = nextWidth;
      window.clearTimeout(resizeTimer);
      resizeTimer = window.setTimeout(() => {
        if (!destroyed) rerenderVisible();
      }, 150);
    });
    resizeObserver.observe(scroller);

    onCleanup(() => {
      window.clearTimeout(resizeTimer);
      renderObserver.disconnect();
      keepObserver.disconnect();
      activeObserver.disconnect();
      resizeObserver.disconnect();
    });

    updateNavUi();
    updateZoomUi();

    // Render page 1 eagerly so first paint is immediate even before observer fires.
    if (slots[0]) {
      slots[0].visible = true;
      slots[0].near = true;
      void renderSlot(slots[0]).catch(failDocument);
    }
  }

  // =========================================================================
  // 2. SPREADSHEETS
  // =========================================================================
  function enhanceSheet() {
    const outer = root.firstElementChild;
    if (!outer || outer.classList.contains("ui-note")) return;

    const tabs = outer.querySelector(":scope > .ui-tabs");
    const content = tabs ? tabs.nextElementSibling : outer.firstElementChild;
    if (!content) return;

    let currentFilter = "";
    let activeRows = [];
    let activeRowTexts = [];

    const searchBox = createSearchBox({
      placeholder: L("filterRows", "筛选行…"),
      onQuery: (query) => {
        currentFilter = query.trim().toLowerCase();
        applySheetFilter();
      },
    });

    outer.classList.add("ui-sheet-shell");
    floatTools(searchBox.el);

    function applySheetFilter() {
      const total = activeRows.length;
      if (!currentFilter) {
        for (const tr of activeRows) tr.hidden = false;
        searchBox.setFilterStatus(total, total, false);
        return;
      }
      let matched = 0;
      for (let i = 0; i < total; i++) {
        const hit = activeRowTexts[i].includes(currentFilter);
        activeRows[i].hidden = !hit;
        if (hit) matched++;
      }
      searchBox.setFilterStatus(matched, total, true);
    }

    function upgradeCurrentTable() {
      const wrap = content.querySelector(".ui-tablewrap");
      const table = wrap?.querySelector("table.ui-table");
      const tbody = table?.querySelector("tbody");
      if (!wrap || !table || !tbody || table.dataset.enhanced === "1") return;
      table.dataset.enhanced = "1";
      wrap.classList.add("ui-sheet-wrap");
      table.classList.add("ui-sheet-table");

      const allRows = Array.from(tbody.querySelectorAll(":scope > tr"));
      const rowCount = allRows.length;
      let colCount = 0;
      for (const tr of allRows) {
        if (tr.children.length > colCount) colCount = tr.children.length;
      }

      if (rowCount >= 1) {
        const headerRow = allRows[0];
        const thead = document.createElement("thead");
        const corner = el("th", "ui-sheet-rn ui-sheet-corner", "#");
        corner.setAttribute("scope", "col");
        headerRow.prepend(corner);
        for (let i = 1; i < headerRow.children.length; i++) {
          const cell = headerRow.children[i];
          cell.setAttribute("role", "columnheader");
          cell.classList.add("ui-sheet-colhead");
        }
        while (headerRow.children.length < colCount + 1) {
          const pad = document.createElement("td");
          pad.setAttribute("role", "columnheader");
          pad.classList.add("ui-sheet-colhead");
          headerRow.append(pad);
        }
        thead.append(headerRow);
        table.prepend(thead);
      }

      const dataRows = allRows.slice(1);
      activeRows = dataRows;
      activeRowTexts = new Array(dataRows.length);
      for (let i = 0; i < dataRows.length; i++) {
        const tr = dataRows[i];
        const cells = Array.from(tr.children, (cell) => cell.textContent || "");
        activeRowTexts[i] = cells.join("\t").toLowerCase();
        const rn = el("th", "ui-sheet-rn", String(i + 1));
        rn.setAttribute("scope", "row");
        tr.prepend(rn);
        while (tr.children.length < colCount + 1) tr.append(el("td"));
      }

      table.addEventListener("click", async (event) => {
        const target = event.target;
        if (!(target instanceof HTMLElement)) return;
        const cell = target.closest("td");
        if (!cell || !table.contains(cell)) return;
        const selected = window.getSelection()?.toString();
        if (selected && selected.length > 0) return;
        const ok = await copyText(cell.textContent || "");
        if (ok) {
          cell.classList.add("is-copied");
          window.setTimeout(() => cell.classList.remove("is-copied"), 600);
          showToast(L("copied", "已复制"));
        } else {
          showToast(L("copyFailed", "复制失败"));
        }
      });

      applySheetFilter();
    }

    upgradeCurrentTable();
    const observer = new MutationObserver(() => upgradeCurrentTable());
    observer.observe(content, { childList: true });
    onCleanup(() => observer.disconnect());
  }

  // =========================================================================
  // 3. WORD, BOOKS, NOTEBOOKS & MARKDOWN
  // =========================================================================
  function enhanceProse() {
    const bodyEl = root.firstElementChild;
    if (!bodyEl) return;
    const markdownEl = bodyEl.classList.contains("ui-markdown")
      ? bodyEl
      : bodyEl.querySelector(".ui-markdown");
    if (!markdownEl) return;

    const proseWrap = el("div", "ui-doc-prose");
    bodyEl.classList.add("ui-doc-prose-body");

    const tools = [];

    // Collapsible TOC when >= 2 headings (h1, h2, h3)
    const headings = Array.from(markdownEl.querySelectorAll("h1, h2, h3")).filter(
      (h) => (h.textContent || "").trim().length > 0
    );
    if (headings.length >= 2) {
      const tocWrap = el("div", "ui-doc-toc-wrap");
      const tocMenu = el("div", "ui-doc-toc-menu");
      tocMenu.hidden = true;
      tocMenu.setAttribute("role", "menu");

      const tocBtn = toolButton({
        label: L("toc", "目录"),
        icon: ICONS.toc,
        onClick: (event) => {
          event.stopPropagation();
          const open = tocMenu.hidden;
          tocMenu.hidden = !open;
          tocBtn.setAttribute("aria-expanded", String(open));
          tocBtn.classList.toggle("is-active", open);
        },
      });
      tocBtn.setAttribute("aria-expanded", "false");
      tocBtn.setAttribute("aria-haspopup", "menu");

      headings.forEach((heading, idx) => {
        if (!heading.id) heading.id = `doc-heading-${idx + 1}`;
        const level = Number(heading.tagName.slice(1)) || 1;
        const item = el("button", `ui-doc-toc-item level-${level}`, (heading.textContent || "").trim());
        item.type = "button";
        item.setAttribute("role", "menuitem");
        item.addEventListener("click", () => {
          tocMenu.hidden = true;
          tocBtn.setAttribute("aria-expanded", "false");
          tocBtn.classList.remove("is-active");
          heading.scrollIntoView({ behavior: scrollBehavior(), block: "start" });
        });
        tocMenu.append(item);
      });

      const closeToc = (event) => {
        if (!tocMenu.hidden && !tocWrap.contains(event.target)) {
          tocMenu.hidden = true;
          tocBtn.setAttribute("aria-expanded", "false");
          tocBtn.classList.remove("is-active");
        }
      };
      const onEsc = (event) => {
        if (event.key === "Escape" && !tocMenu.hidden) {
          tocMenu.hidden = true;
          tocBtn.setAttribute("aria-expanded", "false");
          tocBtn.classList.remove("is-active");
        }
      };
      document.addEventListener("click", closeToc);
      window.addEventListener("keydown", onEsc);
      onCleanup(() => {
        document.removeEventListener("click", closeToc);
        window.removeEventListener("keydown", onEsc);
      });

      tocWrap.append(tocBtn, tocMenu);
      tools.push(tocWrap);
    }

    proseWrap.append(bodyEl);
    root.replaceChildren(proseWrap);
    floatTools(...tools, pageSearch(markdownEl));
  }

  // =========================================================================
  // 4. SLIDES
  // =========================================================================
  function enhanceSlides() {
    const deck = root.firstElementChild;
    if (!deck) return;
    const cards = Array.from(deck.children);
    const total = cards.length;
    cards.forEach((card, index) => {
      card.dataset.slide = String(index + 1);
    });

    let currentSlide = 1;
    const indicator = el("span", "ui-doc-pages");
    indicator.hidden = total < 2;

    function updateUi() {
      indicator.textContent = `${currentSlide} / ${total}`;
    }

    function goToSlide(num) {
      const clamped = Math.max(1, Math.min(total, num));
      currentSlide = clamped;
      updateUi();
      cards[clamped - 1].scrollIntoView({ behavior: scrollBehavior(), block: "center" });
    }

    const ratios = new Map();
    const observer = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          ratios.set(Number(entry.target.dataset.slide), entry.intersectionRatio);
        }
        let best = currentSlide;
        let bestRatio = 0;
        for (const [idx, ratio] of ratios.entries()) {
          if (ratio > bestRatio) {
            bestRatio = ratio;
            best = idx;
          }
        }
        if (bestRatio > 0 && best !== currentSlide) {
          currentSlide = best;
          updateUi();
        }
      },
      { threshold: [0, 0.25, 0.5, 0.75, 1] }
    );
    cards.forEach((card) => observer.observe(card));

    const onKey = (event) => {
      if (isTypingTarget(event.target) || event.metaKey || event.ctrlKey || event.altKey) return;
      if (event.key === "ArrowRight" || event.key === "PageDown") {
        event.preventDefault();
        goToSlide(currentSlide + 1);
      } else if (event.key === "ArrowLeft" || event.key === "PageUp") {
        event.preventDefault();
        goToSlide(currentSlide - 1);
      }
    };
    window.addEventListener("keydown", onKey);
    onCleanup(() => {
      observer.disconnect();
      window.removeEventListener("keydown", onKey);
    });

    updateUi();
    floatTools(indicator, pageSearch(deck));
  }

  // =========================================================================
  // 5. CODE & PLAIN TEXT
  // =========================================================================
  const MAX_LINE_WRAP_BYTES = 2 * 1024 * 1024;
  const MAX_LINE_WRAP_LINES = 20_000;
  // Words more than lines: numbers beside them mean nothing.
  const UNNUMBERED = /(^[^.]+|\.(txt|text|log|srt|vtt|ass|lrc|ics|vcf|rst|tex|nfo))$/i;

  function countLines(str) {
    let count = 1;
    let idx = str.indexOf("\n");
    while (idx !== -1) {
      count++;
      idx = str.indexOf("\n", idx + 1);
    }
    return count;
  }

  /** JSON saved on one line, laid out. Only the space between its parts changes, never a number. Text that is no JSON stays as it is. */
  function laidOut(text) {
    try {
      JSON.parse(text);
    } catch {
      return text;
    }
    const parts = text.match(/"(?:[^"\\]|\\.)*"|[{}\[\],:]|[^\s"{}\[\],:]+/g) || [];
    let depth = 0;
    let out = "";
    // Thousands of brackets in a row would otherwise ask for far more spaces than text.
    const line = () => `\n${"  ".repeat(Math.min(depth, 100))}`;
    parts.forEach((part, at) => {
      const empty = /^[}\]]$/.test(parts[at + 1] || "");
      if (part === "{" || part === "[") {
        depth++;
        out += part + (empty ? "" : line());
      } else if (part === "}" || part === "]") {
        depth = Math.max(0, depth - 1);
        out += (/^[{[]$/.test(parts[at - 1] || "") ? "" : line()) + part;
      } else out += part === "," ? part + line() : part === ":" ? ": " : part;
    });
    return out;
  }

  function enhanceCode() {
    const wrap = root.querySelector(":scope > .ui-code");
    const codeEl = wrap?.querySelector("pre code");
    if (!wrap || !codeEl) return;

    const rawText = codeEl.textContent || "";
    let text = rawText.includes("\r") ? rawText.replace(/\r\n?/g, "\n") : rawText;
    text = text.replace(/\n$/, "");
    // A line to show was counted in the file as it is.
    if (/\.json$/i.test(payload.name) && !payload.targetLine && !text.includes("\n") && text.length <= MAX_LINE_WRAP_BYTES)
      text = laidOut(text);

    const lineCount = countLines(text);
    wrap.dataset.lines = String(!UNNUMBERED.test(payload.name));
    if (text.length > MAX_LINE_WRAP_BYTES || lineCount > MAX_LINE_WRAP_LINES) {
      wrap.dataset.lines = "false";
      codeEl.textContent = text;
    } else {
      wrap.style.setProperty("--code-gutter", `${Math.max(2, String(lineCount).length) + 2.2}ch`);
      const frag = document.createDocumentFragment();
      for (const line of text.split("\n")) {
        const span = el("span", "ui-code-line");
        span.append(line || document.createElement("br"));
        frag.append(span);
      }
      codeEl.replaceChildren(frag);
    }

    const copyBtn = toolButton({
      label: L("copy", "复制"),
      icon: ICONS.copy,
      onClick: async () => {
        showToast((await copyText(rawText)) ? L("copied", "已复制") : L("copyFailed", "复制失败"));
      },
    });
    wrap.classList.add("ui-code-enhanced");
    floatTools(copyBtn, pageSearch(codeEl));
  }

  // =========================================================================
  // ENTRYPOINT
  // =========================================================================
  if (payload.kind === "pdf") {
    void runPdfReader().catch(failDocument);
    return;
  }

  let enhanced = false;
  function runEnhancer() {
    if (enhanced || root.dataset.state !== "ready") return;
    enhanced = true;
    try {
      if (payload.kind === "sheet") enhanceSheet();
      else if (["word", "book", "notebook"].includes(payload.kind) || isMarkdown) enhanceProse();
      else if (payload.kind === "slides") enhanceSlides();
      else if (payload.kind === "archive") floatTools(pageSearch(root));
      else if (payload.kind === "text") enhanceCode();
    } catch {
      // Never break the rendered fallback document if an enhancement fails.
    }
  }

  if (root.dataset.state === "ready") {
    runEnhancer();
  } else {
    const readyObserver = new MutationObserver(() => {
      if (root.dataset.state === "ready") {
        readyObserver.disconnect();
        runEnhancer();
      } else if (root.dataset.state === "failed") {
        readyObserver.disconnect();
      }
    });
    readyObserver.observe(root, { attributes: true, attributeFilter: ["data-state"] });
    onCleanup(() => readyObserver.disconnect());
  }
})();
