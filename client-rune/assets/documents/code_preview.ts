import { groundFor } from "./ground.ts";
(function () {
  "use strict";

  const payloadEl = document.getElementById("preview-payload");
  if (!payloadEl) return;
  let payload;
  try {
    payload = JSON.parse(payloadEl.textContent || "{}");
  } catch (_) {
    return;
  }

  const kind = payload.kind || "html";
  const source = typeof payload.source === "string" ? payload.source : "";
  const renderedHtml = typeof payload.renderedHtml === "string" ? payload.renderedHtml : source;
  const sanitizedSvg = typeof payload.sanitizedSvg === "string" ? payload.sanitizedSvg : "";
  const labels = payload.labels || {};
  const MATH_NS = "http://www.w3.org/1998/Math/MathML";

  const shell = document.getElementById("preview-root");
  if (!shell) return;

  function el(tag, cls, text) {
    const node = document.createElement(tag);
    if (cls) node.className = cls;
    if (text !== undefined) node.textContent = text;
    return node;
  }

  function mathEl(tag, attrs, text) {
    const node = document.createElementNS(MATH_NS, tag);
    if (attrs) {
      for (const k of Object.keys(attrs)) {
        if (attrs[k] !== undefined && attrs[k] !== null) {
          node.setAttribute(k, String(attrs[k]));
        }
      }
    }
    if (text !== undefined) node.textContent = text;
    return node;
  }

  // ---------- HTML srcdoc builder ----------
  const IFRAME_CSP =
    "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; img-src data: blob:; font-src data:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'";

  function buildHtmlSrcdoc(raw) {
    const cspMeta =
      '<meta http-equiv="Content-Security-Policy" content="' + IFRAME_CSP + '">';
    const headPrefix = '<!doctype html><meta charset="utf-8">' + cspMeta;
    const trimmed = raw.trimStart();
    // Always prepend the CSP meta at document start before any user comments/tags so
    // `<!-- <head> -->` or `<title><head></title>` cannot bypass the iframe CSP.
    if (/^(?:<!doctype\b|<html[\s>]|<head[\s>]|<body[\s>])/i.test(trimmed)) {
      return headPrefix + raw;
    }
    return (
      headPrefix +
      '<style>body{margin:16px;font-family:system-ui,-apple-system,sans-serif;}</style><body>' +
      raw +
      "</body>"
    );
  }

  // Rust checks the SVG. Keep it an image throughout, including on parse failures.
  let activeSvgBlobUrl = null;

  function revokeActiveSvgBlobUrl() {
    if (activeSvgBlobUrl) {
      try {
        URL.revokeObjectURL(activeSvgBlobUrl);
      } catch (_) {}
      activeSvgBlobUrl = null;
    }
  }
  window.addEventListener("pagehide", revokeActiveSvgBlobUrl);

  function renderSafeSvgImage(onError) {
    if (!sanitizedSvg) return null;
    revokeActiveSvgBlobUrl();
    const blob = new Blob([sanitizedSvg], { type: "image/svg+xml;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    activeSvgBlobUrl = url;
    const img = el("img", "cp-svg-img");
    img.alt = typeof payload.title === "string" && payload.title ? payload.title : "SVG";
    img.decoding = "async";
    img.referrerPolicy = "no-referrer";
    if (onError) img.addEventListener("error", onError, { once: true });
    img.src = url;
    return img;
  }

  // ---------- Offline LaTeX to native MathML renderer ----------
  const GREEK = {
    alpha: "α", beta: "β", gamma: "γ", delta: "δ", epsilon: "ϵ", varepsilon: "ε",
    zeta: "ζ", eta: "η", theta: "θ", vartheta: "ϑ", iota: "ι", kappa: "κ",
    lambda: "λ", mu: "μ", nu: "ν", xi: "ξ", pi: "π", varpi: "ϖ",
    rho: "ρ", varrho: "ϱ", sigma: "σ", varsigma: "ς", tau: "τ", upsilon: "υ",
    phi: "ϕ", varphi: "φ", chi: "χ", psi: "ψ", omega: "ω",
    Gamma: "Γ", Delta: "Δ", Theta: "Θ", Lambda: "Λ", Xi: "Ξ", Pi: "Π",
    Sigma: "Σ", Upsilon: "Υ", Phi: "Φ", Psi: "Ψ", Omega: "Ω",
  };

  const SYMBOLS = {
    pm: "±", mp: "∓", times: "×", div: "÷", cdot: "·", cdots: "⋯", ldots: "…",
    vdots: "⋮", ddots: "⋱", ast: "∗", star: "⋆", circ: "∘", bullet: "•",
    oplus: "⊕", otimes: "⊗", leq: "≤", le: "≤", geq: "≥", ge: "≥",
    neq: "≠", ne: "≠", approx: "≈", equiv: "≡", sim: "∼", simeq: "≃",
    cong: "≅", propto: "∝", ll: "≪", gg: "≫", infty: "∞",
    to: "→", rightarrow: "→", leftarrow: "←", leftrightarrow: "↔",
    Rightarrow: "⇒", Leftarrow: "⇐", Leftrightarrow: "⇔", implies: "⟹", iff: "⟺",
    mapsto: "↦", in: "∈", notin: "∉", ni: "∋",
    subset: "⊂", subseteq: "⊆", supset: "⊃", supseteq: "⊇",
    cup: "∪", cap: "∩", setminus: "∖", emptyset: "∅", varnothing: "∅",
    forall: "∀", exists: "∃", nexists: "∄", neg: "¬", lnot: "¬",
    land: "∧", lor: "∨", partial: "∂", nabla: "∇", hbar: "ℏ", ell: "ℓ",
    Re: "ℜ", Im: "ℑ", aleph: "ℵ", angle: "∠", perp: "⊥", parallel: "∥",
    triangle: "△", therefore: "∴", because: "∵", prime: "′",
    "{": "{", "}": "}", "|": "‖", langle: "⟨", rangle: "⟩",
    lfloor: "⌊", rfloor: "⌋", lceil: "⌈", rceil: "⌉",
  };

  const BIG_OPS = {
    sum: "∑", prod: "∏", coprod: "∐", int: "∫", iint: "∬", iiint: "∭", oint: "∮",
    bigcup: "⋃", bigcap: "⋂", bigoplus: "⨁", bigotimes: "⨂",
    lim: "lim", max: "max", min: "min", sup: "sup", inf: "inf",
  };

  const FUNCS = new Set([
    "sin", "cos", "tan", "cot", "sec", "csc", "arcsin", "arccos", "arctan",
    "sinh", "cosh", "tanh", "log", "ln", "lg", "exp", "det", "dim", "gcd",
    "arg", "deg", "ker", "Pr", "hom", "mod",
  ]);

  const ACCENTS = {
    hat: "^", widehat: "^", bar: "¯", overline: "¯", vec: "→",
    tilde: "~", widetilde: "~", dot: "˙", ddot: "¨",
  };

  const BB_MAP = {
    A: "𝔸", B: "𝔹", C: "ℂ", D: "𝔻", E: "𝔼", F: "𝔽", G: "𝔾", H: "ℍ", I: "𝕀",
    J: "𝕁", K: "𝕂", L: "𝕃", M: "𝕄", N: "ℕ", O: "𝕆", P: "ℙ", Q: "ℚ", R: "ℝ",
    S: "𝕊", T: "𝕋", U: "𝕌", V: "𝕍", W: "𝕎", X: "𝕏", Y: "𝕐", Z: "ℤ",
  };

  function tokenizeLatex(input) {
    const tokens = [];
    let i = 0;
    while (i < input.length) {
      const ch = input[i];
      if (/\s/.test(ch)) {
        i++;
        continue;
      }
      if (ch === "%") {
        while (i < input.length && input[i] !== "\n") i++;
        continue;
      }
      if (ch === "\\") {
        i++;
        if (i >= input.length) break;
        if (/[A-Za-z]/.test(input[i])) {
          let name = "";
          while (i < input.length && /[A-Za-z]/.test(input[i])) name += input[i++];
          if (name === "begin" || name === "end") {
            tokens.push({ t: name });
          } else {
            tokens.push({ t: "cmd", v: name });
          }
        } else {
          const sym = input[i++];
          tokens.push({ t: "cmd", v: sym });
        }
        continue;
      }
      if (ch === "{" || ch === "}" || ch === "^" || ch === "_" || ch === "&") {
        tokens.push({ t: ch });
        i++;
        continue;
      }
      if (/[0-9]/.test(ch)) {
        let num = "";
        while (i < input.length && /[0-9.]/.test(input[i])) num += input[i++];
        tokens.push({ t: "num", v: num });
        continue;
      }
      if (/[A-Za-z]/.test(ch)) {
        tokens.push({ t: "id", v: ch });
        i++;
        continue;
      }
      tokens.push({ t: "op", v: ch });
      i++;
    }
    return tokens;
  }

  const MAX_LATEX_DEPTH = 64;
  const MAX_LATEX_TOKENS = 20000;

  function latexToMathML(tex) {
    const tokens = tokenizeLatex(tex);
    if (tokens.length > MAX_LATEX_TOKENS) {
      throw new Error("LaTeX expression too large");
    }
    let pos = 0;
    let depth = 0;

    const peek = () => tokens[pos];
    const next = () => tokens[pos++];

    function withDepth(fn) {
      if (++depth > MAX_LATEX_DEPTH) {
        throw new Error("LaTeX nesting too deep");
      }
      try {
        return fn();
      } finally {
        depth--;
      }
    }

    function readRawGroup() {
      if (!peek() || peek().t !== "{") return "";
      next();
      let braceDepth = 1;
      let out = "";
      while (pos < tokens.length && braceDepth > 0) {
        const tk = next();
        if (tk.t === "{") {
          braceDepth++;
          out += "{";
        } else if (tk.t === "}") {
          braceDepth--;
          if (braceDepth > 0) out += "}";
        } else if (tk.t === "cmd") {
          out += tk.v === " " ? " " : "\\" + tk.v;
        } else {
          out += tk.v || tk.t;
        }
      }
      return out;
    }

    function parseSequence(stopFn) {
      return withDepth(() => {
        const items = [];
        while (pos < tokens.length && !(stopFn && stopFn(peek()))) {
          items.push(parseScripted());
        }
        if (items.length === 0) return mathEl("mrow");
        if (items.length === 1) return items[0];
        const row = mathEl("mrow");
        items.forEach((n) => row.appendChild(n));
        return row;
      });
    }

    function parseScripted() {
      return withDepth(() => {
        const base = parseAtom();
        let sub = null;
        let sup = null;
        while (peek() && (peek().t === "_" || peek().t === "^")) {
          const kind = next().t;
          const arg = parseAtom();
          if (kind === "_") sub = arg;
          else sup = arg;
        }
        if (!sub && !sup) return base;
        const isBig = base.getAttribute && base.getAttribute("data-bigop") === "1";
        if (sub && sup) {
          const node = mathEl(isBig ? "munderover" : "msubsup");
          node.appendChild(base);
          node.appendChild(sub);
          node.appendChild(sup);
          return node;
        }
        if (sub) {
          const node = mathEl(isBig ? "munder" : "msub");
          node.appendChild(base);
          node.appendChild(sub);
          return node;
        }
        const node = mathEl(isBig ? "mover" : "msup");
        node.appendChild(base);
        node.appendChild(sup);
        return node;
      });
    }

    function parseDelim() {
      const tk = next();
      if (!tk) return "";
      if (tk.t === "cmd") return SYMBOLS[tk.v] || tk.v;
      const v = tk.v || tk.t;
      return v === "." ? "" : v;
    }

    function parseMatrixRows(endEnv) {
      return withDepth(() => {
        const rows = [];
        let curRow = [];
        let curCell = [];
        const flushCell = () => {
          const mtd = mathEl("mtd");
          if (curCell.length === 1) mtd.appendChild(curCell[0]);
          else {
            const r = mathEl("mrow");
            curCell.forEach((n) => r.appendChild(n));
            mtd.appendChild(r);
          }
          curRow.push(mtd);
          curCell = [];
        };
        const flushRow = () => {
          if (curCell.length || curRow.length) {
            flushCell();
            const mtr = mathEl("mtr");
            curRow.forEach((td) => mtr.appendChild(td));
            rows.push(mtr);
            curRow = [];
          }
        };
        while (pos < tokens.length) {
          const tk = peek();
          if (tk.t === "end") {
            next();
            readRawGroup();
            break;
          }
          if (tk.t === "&") {
            next();
            flushCell();
            continue;
          }
          if (tk.t === "cmd" && tk.v === "\\") {
            next();
            flushRow();
            continue;
          }
          curCell.push(parseScripted());
        }
        flushRow();
        const tbl = mathEl("mtable");
        rows.forEach((r) => tbl.appendChild(r));
        return tbl;
      });
    }

    function parseAtom() {
      return withDepth(() => {
        const tk = peek();
        if (!tk) return mathEl("mrow");
        if (tk.t === "{") {
          next();
          const inner = parseSequence((t) => t.t === "}");
          if (peek() && peek().t === "}") next();
          return inner;
        }
        if (tk.t === "num") {
          next();
          return mathEl("mn", null, tk.v);
        }
        if (tk.t === "id") {
          next();
          return mathEl("mi", null, tk.v);
        }
        if (tk.t === "op") {
          next();
          return mathEl("mo", null, tk.v);
        }
        if (tk.t === "begin") {
          next();
          const env = readRawGroup().trim();
          // Skip optional column spec for array: \begin{array}{cc}
          if (env === "array" && peek() && peek().t === "{") readRawGroup();
          const tbl = parseMatrixRows(env);
          const fences = {
            pmatrix: ["(", ")"],
            bmatrix: ["[", "]"],
            Bmatrix: ["{", "}"],
            vmatrix: ["|", "|"],
            Vmatrix: ["‖", "‖"],
            cases: ["{", ""],
          }[env];
          if (!fences) return tbl;
          const row = mathEl("mrow");
          if (fences[0]) row.appendChild(mathEl("mo", { stretchy: "true" }, fences[0]));
          row.appendChild(tbl);
          if (fences[1]) row.appendChild(mathEl("mo", { stretchy: "true" }, fences[1]));
          return row;
        }
        if (tk.t === "cmd") {
          next();
          const c = tk.v;
          if (c === "frac" || c === "dfrac" || c === "tfrac") {
            const frac = mathEl("mfrac");
            frac.appendChild(parseAtom());
            frac.appendChild(parseAtom());
            return frac;
          }
          if (c === "binom") {
            const row = mathEl("mrow");
            row.appendChild(mathEl("mo", { stretchy: "true" }, "("));
            const frac = mathEl("mfrac", { linethickness: "0" });
            frac.appendChild(parseAtom());
            frac.appendChild(parseAtom());
            row.appendChild(frac);
            row.appendChild(mathEl("mo", { stretchy: "true" }, ")"));
            return row;
          }
          if (c === "sqrt") {
            if (peek() && peek().t === "op" && peek().v === "[") {
              next();
              const idx = parseSequence((t) => t.t === "op" && t.v === "]");
              if (peek() && peek().t === "op" && peek().v === "]") next();
              const root = mathEl("mroot");
              root.appendChild(parseAtom());
              root.appendChild(idx);
              return root;
            }
            const sq = mathEl("msqrt");
            sq.appendChild(parseAtom());
            return sq;
          }
          if (c === "left") {
            const open = parseDelim();
            const inner = parseSequence((t) => t.t === "cmd" && t.v === "right");
            let close = "";
            if (peek() && peek().t === "cmd" && peek().v === "right") {
              next();
              close = parseDelim();
            }
            const row = mathEl("mrow");
            if (open) row.appendChild(mathEl("mo", { stretchy: "true" }, open));
            row.appendChild(inner);
            if (close) row.appendChild(mathEl("mo", { stretchy: "true" }, close));
            return row;
          }
          if (c === "text" || c === "textrm" || c === "mathrm" || c === "operatorname") {
            const rawText = peek() && peek().t === "{" ? readRawGroup() : "";
            return mathEl("mtext", null, rawText);
          }
          if (c === "mathbf" || c === "textbf" || c === "boldsymbol") {
            const inner = parseAtom();
            inner.setAttribute("mathvariant", "bold");
            return inner;
          }
          if (c === "mathbb") {
            const rawText = peek() && peek().t === "{" ? readRawGroup() : "";
            const mapped = rawText
              .split("")
              .map((ch) => BB_MAP[ch] || ch)
              .join("");
            return mathEl("mi", { mathvariant: "normal" }, mapped);
          }
          if (c === "mathcal" || c === "mathit" || c === "mathsf" || c === "texttt") {
            const inner = parseAtom();
            const variant = {
              mathcal: "script",
              mathit: "italic",
              mathsf: "sans-serif",
              texttt: "monospace",
            }[c];
            inner.setAttribute("mathvariant", variant);
            return inner;
          }
          if (ACCENTS[c]) {
            const over = mathEl("mover", { accent: "true" });
            over.appendChild(parseAtom());
            over.appendChild(mathEl("mo", null, ACCENTS[c]));
            return over;
          }
          if (c === "underline") {
            const under = mathEl("munder");
            under.appendChild(parseAtom());
            under.appendChild(mathEl("mo", { stretchy: "true" }, "_"));
            return under;
          }
          if (c === "quad") return mathEl("mspace", { width: "1em" });
          if (c === "qquad") return mathEl("mspace", { width: "2em" });
          if (c === "," || c === ";" || c === ":" || c === " ") {
            return mathEl("mspace", { width: "0.25em" });
          }
          if (c === "!") return mathEl("mspace", { width: "-0.16em" });
          if (BIG_OPS[c]) {
            const op = mathEl("mo", { largeop: "true" }, BIG_OPS[c]);
            op.setAttribute("data-bigop", "1");
            return op;
          }
          if (FUNCS.has(c)) {
            return mathEl("mi", { mathvariant: "normal" }, c);
          }
          if (GREEK[c]) return mathEl("mi", null, GREEK[c]);
          if (SYMBOLS[c]) return mathEl("mo", null, SYMBOLS[c]);
          return mathEl("mi", null, c);
        }
        next();
        return mathEl("mo", null, tk.v || tk.t);
      });
    }

    const math = mathEl("math", { xmlns: MATH_NS, display: "block" });
    math.appendChild(parseSequence(null));
    return math;
  }

  function extractLatexBlocks(raw) {
    const trimmed = raw.trim();
    if (!trimmed) return [];
    const blocks = [];
    const blockRe = /\$\$([\s\S]+?)\$\$|\\\[([\s\S]+?)\\\]/g;
    let match;
    while ((match = blockRe.exec(trimmed)) !== null) {
      const inner = (match[1] || match[2] || "").trim();
      if (inner) blocks.push(inner);
    }
    if (blocks.length) return blocks;
    const stripped = trimmed
      .replace(/^\$|\$$/g, "")
      .replace(/^\\\(|\\\)$/g, "")
      .trim();
    return stripped
      .split(/\n\s*\n+/)
      .map((s) => s.trim())
      .filter(Boolean);
  }

  // ---------- Build UI shell (mounted before running renderers so toolbar/Source always work) ----------
  let mode = "preview";
  let zoom = 100;

  const bar = el("div", "cp-bar");
  const modeGroup = el("div", "cp-group");
  const btnPreview = el("button", "cp-btn", labels.preview || "预览");
  const btnSource = el("button", "cp-btn", labels.source || "源码");
  btnPreview.type = "button";
  btnSource.type = "button";
  modeGroup.append(btnPreview, btnSource);
  bar.appendChild(modeGroup);

  const rightControls = el("div", "cp-group");
  let zoomLabel = null;

  const body = el("div", "cp-body");
  const sourcePre = el("pre", "cp-source cp-hidden", source);
  let previewEl = null;
  let zoomWrap = null;
  let stageEl = null;

  function renderFallback(bannerText, rawText) {
    const fb = el("div", "cp-fallback");
    if (bannerText) {
      fb.appendChild(el("div", "cp-fallback-banner", bannerText));
    }
    fb.appendChild(el("pre", "cp-source", rawText));
    return fb;
  }

  function copySourceText(text) {
    if (navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
      return navigator.clipboard.writeText(text).then(() => true, () => false);
    }
    try {
      const area = document.createElement("textarea");
      area.value = text;
      area.setAttribute("readonly", "");
      area.style.position = "fixed";
      area.style.opacity = "0";
      document.body.appendChild(area);
      area.select();
      const ok = document.execCommand("copy");
      area.remove();
      return Promise.resolve(!!ok);
    } catch (_) {
      return Promise.resolve(false);
    }
  }

  let btnCopy = null;
  if (kind === "html") {
    btnCopy = el("button", "cp-btn cp-hidden", labels.copy || "复制");
    btnCopy.type = "button";
    btnCopy.addEventListener("click", () => {
      copySourceText(source).then((ok) => {
        if (!btnCopy) return;
        btnCopy.textContent = ok ? (labels.copied || "已复制") : (labels.copy || "复制");
        window.setTimeout(() => {
          if (btnCopy) btnCopy.textContent = labels.copy || "复制";
        }, 1600);
      });
    });
    rightControls.appendChild(btnCopy);
    bar.appendChild(rightControls);
  }

  function setMode(nextMode) {
    mode = nextMode;
    btnPreview.setAttribute("aria-pressed", String(mode === "preview"));
    btnSource.setAttribute("aria-pressed", String(mode === "source"));
    if (previewEl) previewEl.classList.toggle("cp-hidden", mode !== "preview");
    sourcePre.classList.toggle("cp-hidden", mode !== "source");
    if (btnCopy) btnCopy.classList.toggle("cp-hidden", mode !== "source");
  }

  btnPreview.addEventListener("click", () => setMode("preview"));
  btnSource.addEventListener("click", () => setMode("source"));

  body.appendChild(sourcePre);
  shell.append(bar, body);

  const failBanner = labels.previewFailed || "预览失败";

  if (kind === "html") {
    const existingFrame = document.getElementById("html-frame");
    try {
      const frame = existingFrame || el("iframe", "cp-frame");
      frame.setAttribute("sandbox", "allow-scripts");
      frame.setAttribute("referrerpolicy", "no-referrer");
      frame.srcdoc = buildHtmlSrcdoc(renderedHtml);
      previewEl = frame;
      body.insertBefore(frame, sourcePre);
    } catch (_) {
      if (existingFrame && existingFrame.parentNode) existingFrame.remove();
      stageEl = el("div", "cp-stage");
      stageEl.appendChild(renderFallback(failBanner, source));
      previewEl = stageEl;
      body.insertBefore(stageEl, sourcePre);
    }
  } else {
    stageEl = el("div", "cp-stage");
    zoomWrap = el("div", "cp-zoom-wrap");
    stageEl.appendChild(zoomWrap);
    previewEl = stageEl;
    body.insertBefore(stageEl, sourcePre);

    // Zoom controls for SVG / LaTeX
    const btnOut = el("button", "cp-btn", "−");
    zoomLabel = el("button", "cp-btn cp-zoom-label", "100%");
    const btnIn = el("button", "cp-btn", "+");
    btnOut.type = "button";
    zoomLabel.type = "button";
    btnIn.type = "button";
    btnOut.title = labels.zoomOut || "缩小";
    zoomLabel.title = labels.zoomReset || "重置缩放";
    btnIn.title = labels.zoomIn || "放大";

    const applyZoom = (nextZoom) => {
      zoom = Math.max(25, Math.min(400, nextZoom));
      zoomLabel.textContent = zoom + "%";
      if (zoomWrap) zoomWrap.style.transform = zoom === 100 ? "" : "scale(" + zoom / 100 + ")";
    };
    btnOut.addEventListener("click", () => applyZoom(zoom - 25));
    zoomLabel.addEventListener("click", () => applyZoom(100));
    btnIn.addEventListener("click", () => applyZoom(zoom + 25));

    if (kind === "svg") {
      stageEl.classList.add("cp-svg-host", "cp-bg-light");
      const showSvgFallback = () => {
        zoomWrap.textContent = "";
        zoomWrap.appendChild(renderFallback(failBanner, sanitizedSvg || source));
      };
      try {
        const img = renderSafeSvgImage(showSvgFallback);
        if (img) {
          zoomWrap.appendChild(img);
          // Light lines on nothing would vanish on the light ground.
          img.decode().then(() => {
            if (groundFor(img) !== "dark") return;
            stageEl.classList.replace("cp-bg-light", "cp-bg-dark");
          }, () => {});
        } else {
          showSvgFallback();
        }
      } catch (_) {
        showSvgFallback();
      }
    } else if (kind === "latex") {
      const stack = el("div", "cp-math-stack");
      try {
        const blocks = extractLatexBlocks(source);
        if (!blocks.length) {
          stack.appendChild(renderFallback(failBanner, source));
        } else {
          for (const block of blocks) {
            try {
              const card = el("div", "cp-math-card");
              card.appendChild(latexToMathML(block));
              stack.appendChild(card);
            } catch (_) {
              stack.appendChild(renderFallback(failBanner, block));
            }
          }
        }
      } catch (_) {
        stack.appendChild(renderFallback(failBanner, source));
      }
      zoomWrap.appendChild(stack);
    }

    rightControls.append(btnOut, zoomLabel, btnIn);
    bar.appendChild(rightControls);
  }

  setMode("preview");
})();
