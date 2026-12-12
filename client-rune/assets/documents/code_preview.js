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
  const isDark = !!payload.dark;
  const labels = payload.labels || {};
  const SVG_NS = "http://www.w3.org/2000/svg";
  const MATH_NS = "http://www.w3.org/1998/Math/MathML";

  const shell = document.getElementById("preview-root");
  if (!shell) return;

  function el(tag, cls, text) {
    const node = document.createElement(tag);
    if (cls) node.className = cls;
    if (text !== undefined) node.textContent = text;
    return node;
  }

  function svgEl(tag, attrs, text) {
    const node = document.createElementNS(SVG_NS, tag);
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

  // ---------- SVG secondary DOM hardening + isolated blob <img> renderer ----------
  const ALLOWED_SVG_TAGS = new Set([
    "a", "circle", "clippath", "defs", "desc", "ellipse",
    "feblend", "fecolormatrix", "fecomponenttransfer", "fecomposite", "feconvolvematrix",
    "fediffuselighting", "fedisplacementmap", "fedistantlight", "fedropshadow", "feflood",
    "fefunca", "fefuncb", "fefuncg", "fefuncr", "fegaussianblur", "femerge", "femergenode",
    "femorphology", "feoffset", "fepointlight", "fespecularlighting", "fespotlight", "fetile",
    "feturbulence", "filter", "g", "line", "lineargradient", "marker", "mask", "metadata",
    "path", "pattern", "polygon", "polyline", "radialgradient", "rect", "stop", "svg",
    "switch", "symbol", "text", "textpath", "title", "tspan", "use",
  ]);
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

  function normalizeSvgUri(rawVal) {
    return String(rawVal || "")
      .replace(/[\u0000-\u0020\u007f]+/g, "")
      .toLowerCase();
  }

  function hasUnsafeSvgCss(rawCss) {
    const norm = String(rawCss || "").replace(/[\u0000-\u001f\u007f]+/g, "").toLowerCase();
    if (norm.includes("@import") || norm.includes("expression(") || norm.includes("javascript:") || norm.includes("vbscript:")) {
      return true;
    }
    let idx = 0;
    while ((idx = norm.indexOf("url(", idx)) !== -1) {
      const end = norm.indexOf(")", idx + 4);
      if (end === -1) return true;
      const inside = norm.slice(idx + 4, end).trim().replace(/^["']|["']$/g, "");
      if (!inside.startsWith("#")) return true;
      idx = end + 1;
    }
    return false;
  }

  function parseSafeSvgXml(rawSvg) {
    const trimmed = rawSvg.trim();
    if (!trimmed) return null;
    const parser = new DOMParser();
    let doc = parser.parseFromString(trimmed, "image/svg+xml");
    let root = doc.documentElement;
    const rootLocal = root && root.localName ? root.localName.toLowerCase() : "";
    if (!root || rootLocal !== "svg" || doc.querySelector("parsererror")) {
      const htmlDoc = parser.parseFromString(trimmed, "text/html");
      root = htmlDoc.querySelector("svg");
    }
    if (!root) return null;

    const walk = (node) => {
      for (let i = node.children.length - 1; i >= 0; i--) {
        const child = node.children[i];
        const tag = child.localName ? child.localName.toLowerCase() : "";
        const ns = child.namespaceURI;
        if ((ns && ns !== SVG_NS) || !ALLOWED_SVG_TAGS.has(tag)) {
          child.remove();
          continue;
        }
        walk(child);
      }
      if (node.attributes) {
        const toDrop = [];
        let promotedHref = null;
        for (let i = 0; i < node.attributes.length; i++) {
          const attr = node.attributes[i];
          const name = attr.name.toLowerCase();
          const local = (attr.localName || name.split(":").pop() || "").toLowerCase();
          const norm = normalizeSvgUri(attr.value);
          if (name.startsWith("on") || local.startsWith("on")) {
            toDrop.push(attr.name);
          } else if (name === "xmlns") {
            if (attr.value.trim() !== SVG_NS) toDrop.push(attr.name);
          } else if (name.startsWith("xmlns:")) {
            if (attr.value.trim() !== SVG_NS) toDrop.push(attr.name);
          } else if (
            norm.includes("javascript:") ||
            norm.includes("vbscript:") ||
            norm.includes("data:")
          ) {
            toDrop.push(attr.name);
          } else if (
            local === "href" ||
            local === "src" ||
            local === "action" ||
            local === "formaction" ||
            local === "poster"
          ) {
            if (!norm || !norm.startsWith("#")) {
              toDrop.push(attr.name);
            } else if (local === "href" && name !== "href") {
              promotedHref = attr.value.trim();
              toDrop.push(attr.name);
            }
          } else if (
            (local === "style" ||
              local === "fill" ||
              local === "stroke" ||
              local === "filter" ||
              local === "clip-path" ||
              local === "mask" ||
              local === "marker-start" ||
              local === "marker-mid" ||
              local === "marker-end" ||
              local === "cursor") &&
            hasUnsafeSvgCss(attr.value)
          ) {
            toDrop.push(attr.name);
          }
        }
        for (const name of toDrop) node.removeAttribute(name);
        if (promotedHref && !node.getAttribute("href")) {
          node.setAttribute("href", promotedHref);
        }
      }
    };
    walk(root);
    root.setAttribute("xmlns", SVG_NS);
    if (!root.getAttribute("width") && !root.getAttribute("height") && root.getAttribute("viewBox")) {
      const parts = root.getAttribute("viewBox").trim().split(/[\s,]+/).map(Number);
      if (parts.length === 4 && Number.isFinite(parts[2]) && Number.isFinite(parts[3]) && parts[2] > 0 && parts[3] > 0) {
        root.setAttribute("width", String(Math.min(Math.max(parts[2], 120), 960)));
        root.setAttribute("height", String(Math.min(Math.max(parts[3], 80), 720)));
      }
    }
    return new XMLSerializer().serializeToString(root);
  }

  function renderSafeSvgImage(rawSvg, onError) {
    const xml = parseSafeSvgXml(rawSvg);
    if (!xml) return null;
    revokeActiveSvgBlobUrl();
    const blob = new Blob([xml], { type: "image/svg+xml;charset=utf-8" });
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

  // ---------- Offline Mermaid SVG renderer ----------
  const MAX_MERMAID_LINES = 500;
  const MAX_MERMAID_LINE_LEN = 2048;
  const MAX_MERMAID_NODES = 200;
  const MAX_MERMAID_EDGES = 400;
  const MAX_MERMAID_CHAIN_STEPS = 64;

  function findFlowchartEdge(str) {
    let noSolid = false;
    let noDashed = false;
    let noThick = false;
    const isWs = (ch) => ch === " " || ch === "\t";
    const readPipeLabel = (pos) => {
      let p = pos;
      while (p < str.length && isWs(str[p])) p++;
      if (str[p] === "|") {
        const end = str.indexOf("|", p + 1);
        if (end !== -1) {
          return { label: str.slice(p + 1, end).trim(), end: end + 1 };
        }
      }
      return { label: "", end: pos };
    };

    for (let i = 0; i < str.length; i++) {
      const c = str[i];
      if (c === "-") {
        if (str.startsWith("-.->", i)) {
          const pipe = readPipeLabel(i + 4);
          return {
            lhs: str.slice(0, i).trim(),
            label: pipe.label,
            style: "dashed",
            arrow: true,
            rhs: str.slice(pipe.end).trim(),
            opStart: i,
          };
        }
        if (str.startsWith("-.-", i)) {
          return {
            lhs: str.slice(0, i).trim(),
            label: "",
            style: "dashed",
            arrow: false,
            rhs: str.slice(i + 3).trim(),
            opStart: i,
          };
        }
        if (!noDashed && str[i + 1] === "." && i + 2 < str.length && isWs(str[i + 2])) {
          const end = str.indexOf(".->", i + 3);
          if (end === -1) {
            noDashed = true;
          } else if (end > i + 3 && isWs(str[end - 1])) {
            const label = str.slice(i + 3, end).trim();
            if (label && !label.includes(".")) {
              return {
                lhs: str.slice(0, i).trim(),
                label,
                style: "dashed",
                arrow: true,
                rhs: str.slice(end + 3).trim(),
                opStart: i,
              };
            }
          }
        }
        if (str.startsWith("-->", i)) {
          const pipe = readPipeLabel(i + 3);
          return {
            lhs: str.slice(0, i).trim(),
            label: pipe.label,
            style: "solid",
            arrow: true,
            rhs: str.slice(pipe.end).trim(),
            opStart: i,
          };
        }
        if (str.startsWith("---", i)) {
          return {
            lhs: str.slice(0, i).trim(),
            label: "",
            style: "solid",
            arrow: false,
            rhs: str.slice(i + 3).trim(),
            opStart: i,
          };
        }
        if (!noSolid && str[i + 1] === "-" && i + 2 < str.length && isWs(str[i + 2])) {
          const end = str.indexOf("-->", i + 3);
          if (end === -1) {
            noSolid = true;
          } else if (end > i + 3 && isWs(str[end - 1])) {
            const label = str.slice(i + 3, end).trim();
            if (label && !/[->=]/.test(label)) {
              return {
                lhs: str.slice(0, i).trim(),
                label,
                style: "solid",
                arrow: true,
                rhs: str.slice(end + 3).trim(),
                opStart: i,
              };
            }
          }
        }
      } else if (c === "=") {
        if (str.startsWith("==>", i)) {
          const pipe = readPipeLabel(i + 3);
          return {
            lhs: str.slice(0, i).trim(),
            label: pipe.label,
            style: "thick",
            arrow: true,
            rhs: str.slice(pipe.end).trim(),
            opStart: i,
          };
        }
        if (str.startsWith("===", i)) {
          return {
            lhs: str.slice(0, i).trim(),
            label: "",
            style: "thick",
            arrow: false,
            rhs: str.slice(i + 3).trim(),
            opStart: i,
          };
        }
        if (!noThick && str[i + 1] === "=" && i + 2 < str.length && isWs(str[i + 2])) {
          const end = str.indexOf("==>", i + 3);
          if (end === -1) {
            noThick = true;
          } else if (end > i + 3 && isWs(str[end - 1])) {
            const label = str.slice(i + 3, end).trim();
            if (label && !label.includes("=")) {
              return {
                lhs: str.slice(0, i).trim(),
                label,
                style: "thick",
                arrow: true,
                rhs: str.slice(end + 3).trim(),
                opStart: i,
              };
            }
          }
        }
      }
    }
    return null;
  }

  function parseSequenceMessage(raw) {
    const colon = raw.indexOf(":");
    if (colon === -1) return null;
    const head = raw.slice(0, colon);
    const text = raw.slice(colon + 1).trim();
    const ops = ["-->>", "->>", "-->", "->", "--x", "-x", "-)"];
    let bestIdx = -1;
    let bestOp = "";
    for (const op of ops) {
      const idx = head.indexOf(op);
      if (idx !== -1 && (bestIdx === -1 || idx < bestIdx || (idx === bestIdx && op.length > bestOp.length))) {
        bestIdx = idx;
        bestOp = op;
      }
    }
    if (bestIdx === -1) return null;
    const from = head.slice(0, bestIdx).trim();
    let to = head.slice(bestIdx + bestOp.length).trim();
    if (to.startsWith("+") || to.startsWith("-")) {
      to = to.slice(1).trim();
    }
    if (!from || !to) return null;
    return { from, to, dashed: bestOp.startsWith("--"), text };
  }

  function measureText(str, fontSize) {
    let units = 0;
    for (const ch of str) {
      units += ch.charCodeAt(0) > 0x2e80 ? 1.85 : 1.0;
    }
    return Math.ceil(units * (fontSize || 13) * 0.62);
  }

  function themePalette() {
    return isDark
      ? {
          bg: "#1e1e24",
          nodeFill: "#2a2b34",
          nodeStroke: "#7383eb",
          subFill: "rgba(115, 131, 235, 0.08)",
          subStroke: "#5865c4",
          edge: "#9ca3b5",
          text: "#f2f2f7",
          muted: "#b0b2c0",
          labelBg: "#25252b",
          noteFill: "#3a3522",
          noteStroke: "#c7a948",
          accent: "#8896ff",
        }
      : {
          bg: "#ffffff",
          nodeFill: "#f6f7fe",
          nodeStroke: "#4c5dd6",
          subFill: "rgba(76, 93, 214, 0.05)",
          subStroke: "#8e9be8",
          edge: "#5c6478",
          text: "#1f2328",
          muted: "#5f6675",
          labelBg: "#ffffff",
          noteFill: "#fff8db",
          noteStroke: "#d4b24c",
          accent: "#4c5dd6",
        };
  }

  function addArrowMarker(defs, id, color) {
    const marker = svgEl("marker", {
      id: id,
      viewBox: "0 0 10 10",
      refX: "8.5",
      refY: "5",
      markerWidth: "7",
      markerHeight: "7",
      orient: "auto-start-reverse",
    });
    marker.appendChild(svgEl("path", { d: "M 0 1.2 L 9 5 L 0 8.8 z", fill: color }));
    defs.appendChild(marker);
  }

  function parseNodeToken(raw) {
    const s = raw.trim();
    const patterns = [
      { re: /^([A-Za-z0-9_.-]+)\(\(([\s\S]*?)\)\)$/, shape: "circle" },
      { re: /^([A-Za-z0-9_.-]+)\(\[([\s\S]*?)\]\)$/, shape: "stadium" },
      { re: /^([A-Za-z0-9_.-]+)\[\[([\s\S]*?)\]\]$/, shape: "subroutine" },
      { re: /^([A-Za-z0-9_.-]+)\[\(([\s\S]*?)\)\]$/, shape: "cylinder" },
      { re: /^([A-Za-z0-9_.-]+)\[([\s\S]*?)\]$/, shape: "rect" },
      { re: /^([A-Za-z0-9_.-]+)\(([\s\S]*?)\)$/, shape: "round" },
      { re: /^([A-Za-z0-9_.-]+)\{([\s\S]*?)\}$/, shape: "diamond" },
      { re: /^([A-Za-z0-9_.-]+)$/, shape: "rect" },
    ];
    for (const p of patterns) {
      const m = s.match(p.re);
      if (m) {
        let label = m[2] !== undefined ? m[2].trim() : m[1];
        if (
          (label.startsWith('"') && label.endsWith('"')) ||
          (label.startsWith("'") && label.endsWith("'"))
        ) {
          label = label.slice(1, -1);
        }
        return { id: m[1], label: label.replace(/<br\s*\/?>/gi, "\n"), shape: p.shape };
      }
    }
    return null;
  }

  function parseFlowchart(lines) {
    const head = lines[0].trim();
    const dirMatch = head.match(/^(?:flowchart|graph)\s+(TD|TB|LR|RL|BT)/i);
    const dir = dirMatch ? dirMatch[1].toUpperCase() : "TD";
    const nodes = new Map();
    const edges = [];
    const subgraphs = [];
    const subStack = [];
    let overflow = false;

    function ensureNode(tok) {
      if (!tok) return null;
      const existing = nodes.get(tok.id);
      if (!existing) {
        if (nodes.size >= MAX_MERMAID_NODES) {
          overflow = true;
          return null;
        }
        nodes.set(tok.id, {
          id: tok.id,
          label: tok.label,
          shape: tok.shape,
          subgraph: subStack.length ? subStack[subStack.length - 1].id : null,
        });
      } else if (tok.label !== tok.id || tok.shape !== "rect") {
        existing.label = tok.label;
        if (tok.shape !== "rect") existing.shape = tok.shape;
      }
      if (subStack.length) {
        const cur = subStack[subStack.length - 1];
        if (!cur.nodes.includes(tok.id)) cur.nodes.push(tok.id);
      }
      return tok.id;
    }

    for (let i = 1; i < lines.length; i++) {
      const raw = lines[i].trim();
      if (!raw || raw.startsWith("%%") || /^(?:classDef|class|style|linkStyle|click)\b/i.test(raw)) {
        continue;
      }
      if (raw.length > MAX_MERMAID_LINE_LEN) return null;
      if (/^subgraph\b/i.test(raw)) {
        const rest = raw.replace(/^subgraph\b/i, "").trim();
        let id = "sub_" + subgraphs.length;
        let title = rest || id;
        const mBracket = rest.match(/^([A-Za-z0-9_.-]+)\s*\[([\s\S]*)\]$/);
        if (mBracket) {
          id = mBracket[1];
          title = mBracket[2].replace(/^["']|["']$/g, "");
        } else if (rest) {
          title = rest.replace(/^["']|["']$/g, "");
        }
        const sg = { id, title, nodes: [] };
        subgraphs.push(sg);
        subStack.push(sg);
        continue;
      }
      if (/^end$/i.test(raw)) {
        subStack.pop();
        continue;
      }

      // Parse possibly chained edges: A --> B --> C (strictly linear-time scanner)
      let remaining = raw;
      let matchedAny = false;
      let prevSources = null;
      let chainSteps = 0;
      while (remaining && ++chainSteps <= MAX_MERMAID_CHAIN_STEPS) {
        const m = findFlowchartEdge(remaining);
        if (!m) break;
        matchedAny = true;
        const lhs = m.lhs;
        const label = m.label;
        const rhs = m.rhs;

        const sources = lhs
          ? lhs.split("&").map(parseNodeToken).map(ensureNode).filter(Boolean)
          : prevSources || [];
        if (overflow) return null;

        const nextMatch = findFlowchartEdge(rhs);
        const targetChunk = nextMatch ? nextMatch.lhs : rhs;
        const targets = targetChunk
          .split("&")
          .map(parseNodeToken)
          .map(ensureNode)
          .filter(Boolean);
        if (overflow) return null;

        if (edges.length + sources.length * targets.length > MAX_MERMAID_EDGES) {
          return null;
        }
        for (const src of sources) {
          for (const dst of targets) {
            edges.push({ from: src, to: dst, label, style: m.style, arrow: m.arrow });
          }
        }
        if (nextMatch) {
          prevSources = targets;
          remaining = rhs.slice(nextMatch.opStart);
        } else {
          remaining = "";
        }
      }
      if (!matchedAny) {
        const single = parseNodeToken(raw.replace(/;$/, ""));
        if (single) ensureNode(single);
        if (overflow) return null;
      }
    }

    if (nodes.size === 0) return null;
    return renderLayeredGraph({ dir, nodes: Array.from(nodes.values()), edges, subgraphs });
  }

  function renderLayeredGraph(graph) {
    const pal = themePalette();
    const horizontal = graph.dir === "LR" || graph.dir === "RL";
    const reversed = graph.dir === "RL" || graph.dir === "BT";
    const nodeMap = new Map(graph.nodes.map((n) => [n.id, n]));

    // Size nodes
    for (const n of graph.nodes) {
      const lines = (n.label || n.id).split("\n");
      const maxW = Math.max(...lines.map((l) => measureText(l, 13)), 36);
      if (n.shape === "start" || n.shape === "end") {
        n.w = 24;
        n.h = 24;
      } else if (n.shape === "circle") {
        const d = Math.max(maxW + 24, lines.length * 18 + 24, 52);
        n.w = d;
        n.h = d;
      } else if (n.shape === "diamond") {
        n.w = Math.max(maxW + 44, 92);
        n.h = Math.max(lines.length * 18 + 38, 60);
      } else {
        n.w = Math.max(maxW + 32, 84);
        n.h = Math.max(lines.length * 18 + 22, 42);
      }
    }

    // Assign layers (cycle-safe longest path)
    const outAdj = new Map(graph.nodes.map((n) => [n.id, []]));
    const inDeg = new Map(graph.nodes.map((n) => [n.id, 0]));
    for (const e of graph.edges) {
      if (e.from !== e.to && outAdj.has(e.from) && outAdj.has(e.to)) {
        outAdj.get(e.from).push(e.to);
        inDeg.set(e.to, (inDeg.get(e.to) || 0) + 1);
      }
    }

    const layer = new Map();
    const queue = [];
    for (const n of graph.nodes) {
      if ((inDeg.get(n.id) || 0) === 0) {
        layer.set(n.id, 0);
        queue.push(n.id);
      }
    }
    if (queue.length === 0) {
      layer.set(graph.nodes[0].id, 0);
      queue.push(graph.nodes[0].id);
    }
    const visits = new Map();
    while (queue.length) {
      const u = queue.shift();
      const lu = layer.get(u) || 0;
      for (const v of outAdj.get(u) || []) {
        const count = (visits.get(v) || 0) + 1;
        if (count > graph.nodes.length + 2) continue;
        visits.set(v, count);
        if ((layer.get(v) || -1) < lu + 1) {
          layer.set(v, lu + 1);
          queue.push(v);
        }
      }
    }
    for (const n of graph.nodes) {
      if (!layer.has(n.id)) layer.set(n.id, 0);
    }

    let maxLayer = 0;
    for (const l of layer.values()) if (l > maxLayer) maxLayer = l;
    if (reversed) {
      for (const [id, l] of layer.entries()) layer.set(id, maxLayer - l);
    }

    const buckets = Array.from({ length: maxLayer + 1 }, () => []);
    for (const n of graph.nodes) buckets[layer.get(n.id)].push(n);

    // Simple barycenter pass to reduce crossings
    for (let li = 1; li < buckets.length; li++) {
      const prevIdx = new Map(buckets[li - 1].map((n, idx) => [n.id, idx]));
      buckets[li].sort((a, b) => {
        const avg = (node) => {
          const parents = graph.edges
            .filter((e) => e.to === node.id && prevIdx.has(e.from))
            .map((e) => prevIdx.get(e.from));
          if (!parents.length) return 1e6;
          return parents.reduce((s, v) => s + v, 0) / parents.length;
        };
        return avg(a) - avg(b);
      });
    }

    const PAD = 36;
    const LAYER_GAP = horizontal ? 78 : 66;
    const SIB_GAP = 32;

    // Position nodes along primary & secondary axis
    const layerSizes = buckets.map((b) =>
      Math.max(...b.map((n) => (horizontal ? n.w : n.h)), 42)
    );
    const crossTotals = buckets.map(
      (b) => b.reduce((sum, n) => sum + (horizontal ? n.h : n.w), 0) + Math.max(0, b.length - 1) * SIB_GAP
    );
    const maxCross = Math.max(...crossTotals, 120);

    let primaryCursor = PAD;
    for (let li = 0; li < buckets.length; li++) {
      const b = buckets[li];
      const lSize = layerSizes[li];
      let crossCursor = PAD + (maxCross - crossTotals[li]) / 2;
      for (const n of b) {
        if (horizontal) {
          n.x = primaryCursor + (lSize - n.w) / 2;
          n.y = crossCursor;
          crossCursor += n.h + SIB_GAP;
        } else {
          n.x = crossCursor;
          n.y = primaryCursor + (lSize - n.h) / 2;
          crossCursor += n.w + SIB_GAP;
        }
      }
      primaryCursor += lSize + LAYER_GAP;
    }

    const totalW = Math.ceil((horizontal ? primaryCursor - LAYER_GAP + PAD : maxCross + PAD * 2));
    const totalH = Math.ceil((horizontal ? maxCross + PAD * 2 : primaryCursor - LAYER_GAP + PAD));

    const svg = svgEl("svg", {
      xmlns: SVG_NS,
      width: totalW,
      height: totalH,
      viewBox: `0 0 ${totalW} ${totalH}`,
    });
    const defs = svgEl("defs");
    addArrowMarker(defs, "cp-arrow", pal.edge);
    svg.appendChild(defs);

    // Subgraph boxes
    for (const sg of graph.subgraphs || []) {
      const members = sg.nodes.map((id) => nodeMap.get(id)).filter(Boolean);
      if (!members.length) continue;
      const minX = Math.min(...members.map((n) => n.x)) - 16;
      const minY = Math.min(...members.map((n) => n.y)) - 30;
      const maxX = Math.max(...members.map((n) => n.x + n.w)) + 16;
      const maxY = Math.max(...members.map((n) => n.y + n.h)) + 16;
      svg.appendChild(
        svgEl("rect", {
          x: minX,
          y: minY,
          width: maxX - minX,
          height: maxY - minY,
          rx: 10,
          fill: pal.subFill,
          stroke: pal.subStroke,
          "stroke-width": 1.25,
          "stroke-dasharray": "5 4",
        })
      );
      svg.appendChild(
        svgEl(
          "text",
          {
            x: minX + 10,
            y: minY + 18,
            fill: pal.muted,
            "font-size": 12,
            "font-weight": 600,
            "font-family": "system-ui, sans-serif",
          },
          sg.title
        )
      );
    }

    // Edges
    for (const e of graph.edges) {
      const a = nodeMap.get(e.from);
      const b = nodeMap.get(e.to);
      if (!a || !b) continue;
      let x1, y1, x2, y2, d, lx, ly;
      if (a.id === b.id) {
        x1 = a.x + a.w;
        y1 = a.y + a.h * 0.35;
        x2 = a.x + a.w;
        y2 = a.y + a.h * 0.7;
        d = `M ${x1} ${y1} C ${x1 + 36} ${y1 - 14}, ${x2 + 36} ${y2 + 14}, ${x2} ${y2}`;
        lx = x1 + 30;
        ly = (y1 + y2) / 2;
      } else if (horizontal) {
        const forward = b.x >= a.x;
        x1 = forward ? a.x + a.w : a.x;
        y1 = a.y + a.h / 2;
        x2 = forward ? b.x : b.x + b.w;
        y2 = b.y + b.h / 2;
        const dx = Math.max(Math.abs(x2 - x1) * 0.45, 24);
        const cx1 = forward ? x1 + dx : x1 - dx;
        const cx2 = forward ? x2 - dx : x2 + dx;
        d = `M ${x1} ${y1} C ${cx1} ${y1}, ${cx2} ${y2}, ${x2} ${y2}`;
        lx = (x1 + x2) / 2;
        ly = (y1 + y2) / 2 - 4;
      } else {
        const forward = b.y >= a.y;
        x1 = a.x + a.w / 2;
        y1 = forward ? a.y + a.h : a.y;
        x2 = b.x + b.w / 2;
        y2 = forward ? b.y : b.y + b.h;
        const dy = Math.max(Math.abs(y2 - y1) * 0.45, 24);
        const cy1 = forward ? y1 + dy : y1 - dy;
        const cy2 = forward ? y2 - dy : y2 + dy;
        d = `M ${x1} ${y1} C ${x1} ${cy1}, ${x2} ${cy2}, ${x2} ${y2}`;
        lx = (x1 + x2) / 2;
        ly = (y1 + y2) / 2;
      }
      const attrs = {
        d,
        fill: "none",
        stroke: pal.edge,
        "stroke-width": e.style === "thick" ? 2.6 : 1.6,
      };
      if (e.style === "dashed") attrs["stroke-dasharray"] = "5 4";
      if (e.arrow) attrs["marker-end"] = "url(#cp-arrow)";
      svg.appendChild(svgEl("path", attrs));

      if (e.label) {
        const lw = measureText(e.label, 11.5) + 12;
        svg.appendChild(
          svgEl("rect", {
            x: lx - lw / 2,
            y: ly - 10,
            width: lw,
            height: 20,
            rx: 6,
            fill: pal.labelBg,
            stroke: pal.subStroke,
            "stroke-width": 0.6,
          })
        );
        svg.appendChild(
          svgEl(
            "text",
            {
              x: lx,
              y: ly + 4,
              "text-anchor": "middle",
              fill: pal.muted,
              "font-size": 11.5,
              "font-family": "system-ui, sans-serif",
            },
            e.label
          )
        );
      }
    }

    // Nodes
    for (const n of graph.nodes) {
      const cx = n.x + n.w / 2;
      const cy = n.y + n.h / 2;
      if (n.shape === "start") {
        svg.appendChild(svgEl("circle", { cx, cy, r: 9, fill: pal.nodeStroke }));
        continue;
      }
      if (n.shape === "end") {
        svg.appendChild(
          svgEl("circle", { cx, cy, r: 11, fill: "none", stroke: pal.nodeStroke, "stroke-width": 2 })
        );
        svg.appendChild(svgEl("circle", { cx, cy, r: 6.5, fill: pal.nodeStroke }));
        continue;
      }
      if (n.shape === "circle") {
        svg.appendChild(
          svgEl("circle", {
            cx,
            cy,
            r: n.w / 2,
            fill: pal.nodeFill,
            stroke: pal.nodeStroke,
            "stroke-width": 1.6,
          })
        );
      } else if (n.shape === "diamond") {
        const pts = `${cx},${n.y} ${n.x + n.w},${cy} ${cx},${n.y + n.h} ${n.x},${cy}`;
        svg.appendChild(
          svgEl("polygon", {
            points: pts,
            fill: pal.nodeFill,
            stroke: pal.nodeStroke,
            "stroke-width": 1.6,
          })
        );
      } else if (n.shape === "cylinder") {
        svg.appendChild(
          svgEl("rect", {
            x: n.x,
            y: n.y + 6,
            width: n.w,
            height: n.h - 12,
            fill: pal.nodeFill,
            stroke: pal.nodeStroke,
            "stroke-width": 1.6,
          })
        );
        svg.appendChild(
          svgEl("ellipse", {
            cx,
            cy: n.y + 6,
            rx: n.w / 2,
            ry: 6,
            fill: pal.nodeFill,
            stroke: pal.nodeStroke,
            "stroke-width": 1.6,
          })
        );
        svg.appendChild(
          svgEl("path", {
            d: `M ${n.x} ${n.y + n.h - 6} A ${n.w / 2} 6 0 0 0 ${n.x + n.w} ${n.y + n.h - 6}`,
            fill: pal.nodeFill,
            stroke: pal.nodeStroke,
            "stroke-width": 1.6,
          })
        );
      } else {
        const rx = n.shape === "stadium" ? n.h / 2 : n.shape === "round" ? 12 : 6;
        svg.appendChild(
          svgEl("rect", {
            x: n.x,
            y: n.y,
            width: n.w,
            height: n.h,
            rx,
            fill: pal.nodeFill,
            stroke: pal.nodeStroke,
            "stroke-width": 1.6,
          })
        );
        if (n.shape === "subroutine") {
          svg.appendChild(
            svgEl("line", {
              x1: n.x + 8,
              y1: n.y,
              x2: n.x + 8,
              y2: n.y + n.h,
              stroke: pal.nodeStroke,
              "stroke-width": 1.2,
            })
          );
          svg.appendChild(
            svgEl("line", {
              x1: n.x + n.w - 8,
              y1: n.y,
              x2: n.x + n.w - 8,
              y2: n.y + n.h,
              stroke: pal.nodeStroke,
              "stroke-width": 1.2,
            })
          );
        }
      }

      const lines = (n.label || n.id).split("\n");
      const startY = cy - ((lines.length - 1) * 17) / 2 + 4.5;
      lines.forEach((line, idx) => {
        svg.appendChild(
          svgEl(
            "text",
            {
              x: cx,
              y: startY + idx * 17,
              "text-anchor": "middle",
              fill: pal.text,
              "font-size": 13,
              "font-weight": 500,
              "font-family": "system-ui, 'Noto Sans SC', sans-serif",
            },
            line
          )
        );
      });
    }
    return svg;
  }

  function parseSequenceDiagram(lines) {
    const pal = themePalette();
    const participants = [];
    const pMap = new Map();
    const events = [];
    let autonumber = false;

    let overflow = false;

    function ensureParticipant(id, label, kind) {
      if (!pMap.has(id)) {
        if (participants.length >= MAX_MERMAID_NODES) {
          overflow = true;
          return;
        }
        const p = { id, label: label || id, kind: kind || "participant" };
        pMap.set(id, p);
        participants.push(p);
      } else if (label) {
        pMap.get(id).label = label;
      }
    }

    for (let i = 1; i < lines.length; i++) {
      const raw = lines[i].trim();
      if (!raw || raw.startsWith("%%")) continue;
      if (raw.length > MAX_MERMAID_LINE_LEN) return null;
      if (/^autonumber$/i.test(raw)) {
        autonumber = true;
        continue;
      }
      const pMatch = raw.match(/^(participant|actor)\s+([^\s]+)(?:\s+as\s+(.+))?$/i);
      if (pMatch) {
        ensureParticipant(pMatch[2], (pMatch[3] || pMatch[2]).trim(), pMatch[1].toLowerCase());
        if (overflow) return null;
        continue;
      }
      const noteMatch = raw.match(/^Note\s+(over|right of|left of)\s+([^:]+):\s*(.*)$/i);
      if (noteMatch) {
        const targets = noteMatch[2].split(",").map((s) => s.trim()).filter(Boolean);
        if (!targets.length) continue;
        targets.forEach((t) => ensureParticipant(t));
        if (overflow || events.length >= MAX_MERMAID_EDGES) return null;
        events.push({ type: "note", pos: noteMatch[1].toLowerCase(), targets, text: noteMatch[3].trim() });
        continue;
      }
      const msg = parseSequenceMessage(raw);
      if (msg) {
        ensureParticipant(msg.from);
        ensureParticipant(msg.to);
        if (overflow || events.length >= MAX_MERMAID_EDGES) return null;
        events.push({
          type: "msg",
          from: msg.from,
          to: msg.to,
          dashed: msg.dashed,
          text: msg.text,
        });
      }
    }
    if (!participants.length) return null;

    const COL_W = 160;
    const BOX_H = 38;
    const TOP_Y = 24;
    const ROW_H = 44;
    const PAD_X = 32;
    const colX = new Map();
    participants.forEach((p, i) => colX.set(p.id, PAD_X + i * COL_W + COL_W / 2));

    let curY = TOP_Y + BOX_H + 28;
    const rows = [];
    let step = 0;
    for (const ev of events) {
      if (ev.type === "msg") {
        step += 1;
        rows.push({ ...ev, y: curY, num: autonumber ? step : null });
        curY += ev.from === ev.to ? ROW_H + 16 : ROW_H;
      } else {
        rows.push({ ...ev, y: curY });
        curY += ROW_H + 4;
      }
    }

    const totalW = Math.max(PAD_X * 2 + participants.length * COL_W, 320);
    const footY = curY + 14;
    const totalH = footY + BOX_H + 24;
    const svg = svgEl("svg", {
      xmlns: SVG_NS,
      width: totalW,
      height: totalH,
      viewBox: `0 0 ${totalW} ${totalH}`,
    });
    const defs = svgEl("defs");
    addArrowMarker(defs, "seq-arrow", pal.edge);
    svg.appendChild(defs);

    function drawBox(p, y) {
      const cx = colX.get(p.id);
      const bw = Math.min(Math.max(measureText(p.label, 13) + 28, 92), COL_W - 18);
      svg.appendChild(
        svgEl("rect", {
          x: cx - bw / 2,
          y,
          width: bw,
          height: BOX_H,
          rx: p.kind === "actor" ? 19 : 8,
          fill: pal.nodeFill,
          stroke: pal.nodeStroke,
          "stroke-width": 1.6,
        })
      );
      svg.appendChild(
        svgEl(
          "text",
          {
            x: cx,
            y: y + BOX_H / 2 + 4.5,
            "text-anchor": "middle",
            fill: pal.text,
            "font-size": 13,
            "font-weight": 600,
            "font-family": "system-ui, 'Noto Sans SC', sans-serif",
          },
          p.label
        )
      );
    }

    for (const p of participants) {
      const cx = colX.get(p.id);
      svg.appendChild(
        svgEl("line", {
          x1: cx,
          y1: TOP_Y + BOX_H,
          x2: cx,
          y2: footY,
          stroke: pal.subStroke,
          "stroke-width": 1.2,
          "stroke-dasharray": "5 5",
        })
      );
      drawBox(p, TOP_Y);
      drawBox(p, footY);
    }

    for (const row of rows) {
      if (row.type === "note") {
        const xs = row.targets.map((id) => colX.get(id)).filter((v) => v !== undefined);
        if (!xs.length) continue;
        const minX = Math.min(...xs);
        const maxX = Math.max(...xs);
        const nw = Math.max(maxX - minX + 90, measureText(row.text, 12) + 24);
        let nx = (minX + maxX) / 2 - nw / 2;
        if (row.pos === "right of") nx = maxX + 12;
        if (row.pos === "left of") nx = minX - nw - 12;
        svg.appendChild(
          svgEl("rect", {
            x: nx,
            y: row.y - 14,
            width: nw,
            height: 28,
            rx: 6,
            fill: pal.noteFill,
            stroke: pal.noteStroke,
            "stroke-width": 1.2,
          })
        );
        svg.appendChild(
          svgEl(
            "text",
            {
              x: nx + nw / 2,
              y: row.y + 4,
              "text-anchor": "middle",
              fill: pal.text,
              "font-size": 12,
              "font-family": "system-ui, 'Noto Sans SC', sans-serif",
            },
            row.text
          )
        );
      } else {
        const x1 = colX.get(row.from);
        const x2 = colX.get(row.to);
        if (x1 === undefined || x2 === undefined) continue;
        const label = row.num ? `${row.num}. ${row.text}` : row.text;
        if (row.from === row.to) {
          const d = `M ${x1} ${row.y} H ${x1 + 48} V ${row.y + 22} H ${x1 + 2}`;
          const attrs = {
            d,
            fill: "none",
            stroke: pal.edge,
            "stroke-width": 1.6,
            "marker-end": "url(#seq-arrow)",
          };
          if (row.dashed) attrs["stroke-dasharray"] = "5 4";
          svg.appendChild(svgEl("path", attrs));
          svg.appendChild(
            svgEl(
              "text",
              {
                x: x1 + 54,
                y: row.y + 14,
                fill: pal.text,
                "font-size": 12,
                "font-family": "system-ui, 'Noto Sans SC', sans-serif",
              },
              label
            )
          );
        } else {
          const attrs = {
            x1,
            y1: row.y,
            x2: x2 + (x2 > x1 ? -3 : 3),
            y2: row.y,
            stroke: pal.edge,
            "stroke-width": 1.6,
            "marker-end": "url(#seq-arrow)",
          };
          if (row.dashed) attrs["stroke-dasharray"] = "5 4";
          svg.appendChild(svgEl("line", attrs));
          svg.appendChild(
            svgEl(
              "text",
              {
                x: (x1 + x2) / 2,
                y: row.y - 7,
                "text-anchor": "middle",
                fill: pal.text,
                "font-size": 12,
                "font-family": "system-ui, 'Noto Sans SC', sans-serif",
              },
              label
            )
          );
        }
      }
    }
    return svg;
  }

  function parseStateDiagram(lines) {
    const nodes = new Map();
    const edges = [];
    let endCount = 0;
    let overflow = false;

    function ensureState(rawId, isTarget) {
      if (rawId === "[*]") {
        if (!isTarget) {
          if (!nodes.has("__start__")) {
            if (nodes.size >= MAX_MERMAID_NODES) {
              overflow = true;
              return null;
            }
            nodes.set("__start__", { id: "__start__", label: "", shape: "start" });
          }
          return "__start__";
        }
        if (nodes.size >= MAX_MERMAID_NODES) {
          overflow = true;
          return null;
        }
        const eid = "__end_" + endCount++;
        nodes.set(eid, { id: eid, label: "", shape: "end" });
        return eid;
      }
      if (!nodes.has(rawId)) {
        if (nodes.size >= MAX_MERMAID_NODES) {
          overflow = true;
          return null;
        }
        nodes.set(rawId, { id: rawId, label: rawId, shape: "round" });
      }
      return rawId;
    }

    for (let i = 1; i < lines.length; i++) {
      const raw = lines[i].trim();
      if (!raw || raw.startsWith("%%") || /^direction\b/i.test(raw)) continue;
      if (raw.length > MAX_MERMAID_LINE_LEN) return null;
      const alias = raw.match(/^state\s+"([^"]+)"\s+as\s+([A-Za-z0-9_.-]+)$/i);
      if (alias) {
        if (!nodes.has(alias[2]) && nodes.size >= MAX_MERMAID_NODES) return null;
        nodes.set(alias[2], { id: alias[2], label: alias[1], shape: "round" });
        continue;
      }
      const trans = raw.match(/^(\[\*\]|[A-Za-z0-9_.-]+)\s*-->\s*(\[\*\]|[A-Za-z0-9_.-]+)(?:\s*:\s*(.*))?$/);
      if (trans) {
        const from = ensureState(trans[1], false);
        const to = ensureState(trans[2], true);
        if (overflow || !from || !to || edges.length >= MAX_MERMAID_EDGES) return null;
        edges.push({ from, to, label: (trans[3] || "").trim(), style: "solid", arrow: true });
        continue;
      }
      const desc = raw.match(/^([A-Za-z0-9_.-]+)\s*:\s*(.+)$/);
      if (desc) {
        const existing = nodes.get(desc[1]);
        if (existing) existing.label = `${desc[1]}\n${desc[2].trim()}`;
        else {
          if (nodes.size >= MAX_MERMAID_NODES) return null;
          nodes.set(desc[1], { id: desc[1], label: `${desc[1]}\n${desc[2].trim()}`, shape: "round" });
        }
      }
    }
    if (!nodes.size) return null;
    return renderLayeredGraph({ dir: "TD", nodes: Array.from(nodes.values()), edges, subgraphs: [] });
  }

  function parsePieChart(lines) {
    const pal = themePalette();
    let title = "";
    const items = [];
    for (let i = 1; i < lines.length; i++) {
      const raw = lines[i].trim();
      if (!raw || raw.startsWith("%%")) continue;
      if (raw.length > MAX_MERMAID_LINE_LEN) return null;
      const tMatch = raw.match(/^title\s+(.+)$/i);
      if (tMatch) {
        title = tMatch[1].trim();
        continue;
      }
      const itemMatch = raw.match(/^"([^"]+)"\s*:\s*([0-9]+(?:\.[0-9]+)?)$/);
      if (itemMatch) {
        if (items.length >= MAX_MERMAID_NODES) return null;
        const value = parseFloat(itemMatch[2]);
        if (Number.isFinite(value) && value > 0) items.push({ label: itemMatch[1], value });
      }
    }
    if (!items.length) return null;
    const total = items.reduce((s, it) => s + it.value, 0);
    if (!Number.isFinite(total) || total <= 0) return null;
    const colors = [
      "#4c5dd6",
      "#2aa876",
      "#e07a3d",
      "#9b5de5",
      "#d64c7f",
      "#2f9ec2",
      "#c99a2e",
      "#5b8c5a",
    ];
    const r = 105;
    const cx = 140;
    const cy = title ? 160 : 132;
    const legendX = cx + r + 42;
    const maxLabelW = Math.max(...items.map((it) => measureText(it.label + " (100.0%)", 12.5)), 120);
    const totalW = Math.ceil(legendX + maxLabelW + 32);
    const totalH = Math.ceil(Math.max(cy + r + 28, (title ? 72 : 44) + items.length * 26 + 24));

    const svg = svgEl("svg", {
      xmlns: SVG_NS,
      width: totalW,
      height: totalH,
      viewBox: `0 0 ${totalW} ${totalH}`,
    });
    if (title) {
      svg.appendChild(
        svgEl(
          "text",
          {
            x: totalW / 2,
            y: 28,
            "text-anchor": "middle",
            fill: pal.text,
            "font-size": 15,
            "font-weight": 600,
            "font-family": "system-ui, 'Noto Sans SC', sans-serif",
          },
          title
        )
      );
    }

    let angle = -Math.PI / 2;
    items.forEach((it, idx) => {
      const frac = it.value / total;
      const sweep = frac * Math.PI * 2;
      const color = colors[idx % colors.length];
      if (items.length === 1) {
        svg.appendChild(svgEl("circle", { cx, cy, r, fill: color }));
      } else {
        const x1 = cx + r * Math.cos(angle);
        const y1 = cy + r * Math.sin(angle);
        const x2 = cx + r * Math.cos(angle + sweep);
        const y2 = cy + r * Math.sin(angle + sweep);
        const large = sweep > Math.PI ? 1 : 0;
        const d = `M ${cx} ${cy} L ${x1} ${y1} A ${r} ${r} 0 ${large} 1 ${x2} ${y2} Z`;
        svg.appendChild(
          svgEl("path", { d, fill: color, stroke: pal.bg, "stroke-width": 1.5 })
        );
      }
      if (frac >= 0.06) {
        const mid = angle + sweep / 2;
        const tx = cx + r * 0.62 * Math.cos(mid);
        const ty = cy + r * 0.62 * Math.sin(mid) + 4;
        svg.appendChild(
          svgEl(
            "text",
            {
              x: tx,
              y: ty,
              "text-anchor": "middle",
              fill: "#ffffff",
              "font-size": 11.5,
              "font-weight": 600,
              "font-family": "system-ui, sans-serif",
            },
            `${Math.round(frac * 100)}%`
          )
        );
      }
      const ly = (title ? 68 : 40) + idx * 26;
      svg.appendChild(svgEl("rect", { x: legendX, y: ly - 10, width: 12, height: 12, rx: 3, fill: color }));
      svg.appendChild(
        svgEl(
          "text",
          {
            x: legendX + 20,
            y: ly,
            fill: pal.text,
            "font-size": 12.5,
            "font-family": "system-ui, 'Noto Sans SC', sans-serif",
          },
          `${it.label} (${(frac * 100).toFixed(1)}%)`
        )
      );
      angle += sweep;
    });
    return svg;
  }

  function renderMermaid(raw) {
    const lines = raw
      .replace(/\r\n?/g, "\n")
      .split("\n")
      .map((l) => l.trim())
      .filter((l) => l && !l.startsWith("%%"));
    if (!lines.length || lines.length > MAX_MERMAID_LINES) return null;
    const head = lines[0];
    if (/^(?:flowchart|graph)\b/i.test(head)) return parseFlowchart(lines);
    if (/^sequenceDiagram\b/i.test(head)) return parseSequenceDiagram(lines);
    if (/^stateDiagram(?:-v2)?\b/i.test(head)) return parseStateDiagram(lines);
    if (/^pie\b/i.test(head)) return parsePieChart(lines);
    return null;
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
  let svgBg = isDark ? "dark" : "light";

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
  let bgBtns = null;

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

    // Zoom controls for SVG / Mermaid / LaTeX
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
      stageEl.classList.add("cp-svg-host", svgBg === "dark" ? "cp-bg-dark" : "cp-bg-light");
      // Background selector for SVG
      const bgGroup = el("div", "cp-group");
      const bLight = el("button", "cp-btn", labels.bgLight || "浅色背景");
      const bDark = el("button", "cp-btn", labels.bgDark || "深色背景");
      const bGrid = el("button", "cp-btn", labels.bgGrid || "透明棋盘");
      [bLight, bDark, bGrid].forEach((b) => (b.type = "button"));
      bgBtns = { light: bLight, dark: bDark, grid: bGrid };
      const applyBg = (nextBg) => {
        svgBg = nextBg;
        stageEl.classList.remove("cp-bg-light", "cp-bg-dark", "cp-bg-grid");
        stageEl.classList.add("cp-bg-" + svgBg);
        Object.keys(bgBtns).forEach((k) => bgBtns[k].setAttribute("aria-pressed", String(k === svgBg)));
      };
      bLight.addEventListener("click", () => applyBg("light"));
      bDark.addEventListener("click", () => applyBg("dark"));
      bGrid.addEventListener("click", () => applyBg("grid"));
      bgGroup.append(bLight, bDark, bGrid);
      bar.appendChild(bgGroup);
      applyBg(svgBg);

      const showSvgFallback = () => {
        zoomWrap.textContent = "";
        zoomWrap.appendChild(renderFallback(failBanner, sanitizedSvg || source));
      };
      try {
        const img = renderSafeSvgImage(sanitizedSvg, showSvgFallback);
        if (img) {
          zoomWrap.appendChild(img);
        } else {
          showSvgFallback();
        }
      } catch (_) {
        showSvgFallback();
      }
    } else if (kind === "mermaid") {
      stageEl.classList.add("cp-mermaid-host");
      let diagram = null;
      try {
        diagram = renderMermaid(source);
      } catch (_) {
        diagram = null;
      }
      if (diagram) {
        zoomWrap.appendChild(diagram);
      } else {
        zoomWrap.appendChild(
          renderFallback(
            labels.unsupportedMermaid || failBanner,
            source
          )
        );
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
