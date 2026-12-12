// The React workbench's local document readers; this surface has no account/API bridge.
import { readDelimited, readSheets, readSlides, readText, readWord } from "../../../shared/officeRead.ts";
import type { Block, Run, Sheet } from "../../../shared/officeRead.ts";
import { micromark } from "micromark";
import { gfm, gfmHtml } from "micromark-extension-gfm";
import type * as PdfJs from "pdfjs-dist/legacy/build/pdf.mjs";

/** Set by pdf.js, the script a PDF's page carries before this one. */
declare const pdfjs: typeof PdfJs;

type Payload = {
  name: string; kind: string; data: string; peek: boolean;
  labels: { failed: string; empty: string; rows: string; sheet: string; copied: string; copy: string; copyFailed: string };
};
const payload: Payload = JSON.parse(document.getElementById("payload")!.textContent!);
const root = document.getElementById("document")!;
const made: string[] = [];
const unpack = (base64: string) => Uint8Array.from(atob(base64), (c) => c.charCodeAt(0));
const bytes = unpack(payload.data);
const buffer = bytes.buffer;

function element(tag: string, className = "", value?: string) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (value !== undefined) node.textContent = value;
  return node;
}
function local(data: BlobPart, type: string) {
  const url = URL.createObjectURL(new Blob([data], { type }));
  made.push(url);
  return url;
}
function safeLink(value?: string): string | undefined {
  if (!value) return;
  try {
    const url = new URL(value);
    if (["https:", "http:", "mailto:"].includes(url.protocol) && !url.username && !url.password) return url.href;
  } catch { /* Malformed and relative links are inert document text. */ }
}
function runs(parent: HTMLElement, items: Run[]) {
  for (const run of items) {
    let node = element("span", "", run.text);
    if (run.bold) { const next = element("strong"); next.append(node); node = next; }
    if (run.italic) { const next = element("em"); next.append(node); node = next; }
    const href = safeLink(run.href);
    if (href) {
      const anchor = element("a") as HTMLAnchorElement;
      anchor.href = href; anchor.rel = "noopener noreferrer"; anchor.append(node); node = anchor;
    }
    parent.append(node);
  }
}
function table(rows: string[][]) {
  const wrap = element("div", "ui-tablewrap");
  const table = element("table", "ui-table"); table.setAttribute("data-text", "");
  const body = element("tbody");
  for (const cells of rows) {
    const row = element("tr");
    for (const cell of cells) row.append(element("td", "", cell));
    body.append(row);
  }
  table.append(body); wrap.append(table); return wrap;
}
function blocks(items: Block[]) {
  const wrap = element("div", "ui-markdown");
  for (const block of items) {
    if (block.tag === "table") wrap.append(table(block.rows));
    else if (block.tag === "img") {
      // The reader only creates local blob URLs from the selected ZIP; never trust a remote src.
      if (!block.src.startsWith("blob:")) continue;
      made.push(block.src);
      const image = element("img") as HTMLImageElement; image.src = block.src; image.alt = ""; wrap.append(image);
    } else if (block.tag === "ul") {
      const list = element("ul");
      for (const item of block.items) { const li = element("li"); runs(li, item); list.append(li); }
      wrap.append(list);
    } else { const line = element(block.tag); runs(line, block.runs); wrap.append(line); }
  }
  return wrap;
}
function paper(body: HTMLElement, label?: string) {
  const wrap = element("div", "ui-filepaper");
  if (label) wrap.dataset.label = label;
  wrap.append(body); return wrap;
}
function sheets(items: Sheet[]) {
  if (!items.length) return element("p", "ui-note", payload.labels.empty);
  const wrap = element("div");
  const content = element("div");
  const show = (index: number) => {
    const sheet = items[index]; content.replaceChildren(table(payload.peek ? sheet.rows.slice(0, 12) : sheet.rows));
    if (!payload.peek && sheet.cut) content.append(element("p", "ui-note", payload.labels.rows.replace("{0}", String(sheet.rows.length))));
  };
  if (!payload.peek && items.length > 1) {
    const tabs = element("div", "ui-tabs"); tabs.setAttribute("role", "tablist"); tabs.setAttribute("aria-label", payload.labels.sheet);
    items.forEach((sheet, index) => {
      const button = element("button", "", sheet.name); button.setAttribute("role", "tab");
      button.setAttribute("aria-selected", String(index === 0));
      button.onclick = () => {
        tabs.querySelectorAll("button").forEach((tab) => tab.setAttribute("aria-selected", String(tab === button)));
        show(index);
      };
      tabs.append(button);
    });
    wrap.append(tabs);
  }
  wrap.append(content); show(0); return wrap;
}
function code(value: string) {
  const wrap = element("div", "ui-code");
  if (!payload.peek) {
    const bar = element("div", "ui-code-bar");
    bar.append(element("span", "", payload.name.split(".").pop()));
    const copy = element("button", "", payload.labels.copy);
    copy.onclick = async () => {
      try { await navigator.clipboard.writeText(value); copy.textContent = payload.labels.copied; }
      catch { copy.textContent = payload.labels.copyFailed; }
    };
    bar.append(copy); wrap.append(bar);
  }
  const pre = element("pre"); pre.append(element("code", "", value)); wrap.append(pre); return wrap;
}
function markdown(value: string) {
  // Raw HTML is escaped by micromark. CSP prevents remote requests even before this filter.
  const parsed = new DOMParser().parseFromString(micromark(value, { extensions: [gfm()], htmlExtensions: [gfmHtml()] }), "text/html");
  for (const image of parsed.querySelectorAll("img")) image.replaceWith(document.createTextNode(image.getAttribute("alt") || image.getAttribute("src") || ""));
  for (const anchor of parsed.querySelectorAll("a")) {
    const href = safeLink(anchor.getAttribute("href") || "");
    if (!href) anchor.removeAttribute("href");
    else { anchor.href = href; anchor.rel = "noopener noreferrer"; }
  }
  const wrap = element("div", "ui-markdown"); wrap.append(...Array.from(parsed.body.childNodes)); return wrap;
}
/** What pdf.js reads besides the file. The page may fetch nothing, so it carries Adobe's character maps. */
class Carried {
  static cmaps?: Record<string, string>;
  async fetch({ kind, filename }: { kind: string; filename: string }) {
    Carried.cmaps ??= JSON.parse(document.getElementById("pdf-cmaps")!.textContent!);
    const packed = kind === "cMapUrl" && Carried.cmaps![filename.replace(/\.bcmap$/, "")];
    if (!packed) throw new Error(`Not carried: ${filename}`);
    return unpack(packed);
  }
}
async function pdfDocument() {
  const job = pdfjs.getDocument({
    data: buffer.slice(0), isEvalSupported: false, useSystemFonts: false,
    // Fonts the file only names (common in Japanese, Chinese and Korean invoices) need Adobe's
    // character tables to say which characters their codes are.
    BinaryDataFactory: Carried, cMapPacked: true,
    // WebAssembly is not allowed here: scanned pictures (JPEG 2000, JBIG2, fax) decode with the
    // JavaScript decoders built into pdf.js.
    // Known limit: an A4 page scanned as JPEG 2000 takes about 3 s; WebAssembly would need the page's policy to allow it.
    useWasm: false,
  });
  const doc = await job.promise;
  window.addEventListener("pagehide", () => void job.destroy(), { once: true });
  const wrap = element("div");
  for (let index = 1; index <= (payload.peek ? 1 : doc.numPages); index++) {
    const canvas = element("canvas") as HTMLCanvasElement;
    const page = paper(canvas); page.style.aspectRatio = "1 / 1.41421356"; wrap.append(page);
    let drawn = false;
    const observer = new IntersectionObserver((entries) => {
      if (drawn || !entries.some((entry) => entry.isIntersecting)) return;
      drawn = true; observer.disconnect();
      void (async () => {
        const source = await doc.getPage(index);
        const size = source.getViewport({ scale: 1 });
        const viewport = source.getViewport({ scale: (Math.max(1, page.clientWidth) * devicePixelRatio) / size.width });
        canvas.width = viewport.width; canvas.height = viewport.height;
        page.style.aspectRatio = String(size.width / size.height);
        await source.render({ canvasContext: canvas.getContext("2d")!, viewport }).promise;
        canvas.dataset.painted = "true";
      })().catch(fail);
    }, { rootMargin: "400px" });
    observer.observe(page);
  }
  return wrap;
}
function fail() { root.replaceChildren(element("p", "ui-error", payload.labels.failed)); root.dataset.state = "failed"; }
async function show() {
  let body: HTMLElement;
  if (payload.kind === "word") {
    const content = await readWord(buffer); body = payload.peek ? blocks(content.slice(0, 8)) : paper(blocks(content));
  } else if (payload.kind === "sheet") body = sheets(/\.xlsx$/i.test(payload.name) ? await readSheets(buffer) : readDelimited(readText(buffer), /\.tsv$/i.test(payload.name) ? "\t" : ","));
  else if (payload.kind === "slides") {
    const content = await readSlides(buffer); body = element("div");
    for (const [index, slide] of (payload.peek ? content.slice(0, 1) : content).entries()) body.append(paper(blocks(slide), payload.peek ? undefined : String(index + 1)));
  } else if (payload.kind === "pdf") body = await pdfDocument();
  else if (payload.kind === "image") {
    const image = element("img", "ui-file-image") as HTMLImageElement; image.src = local(buffer, `image/${/\.jpe?g$/i.test(payload.name) ? "jpeg" : payload.name.split(".").pop()!.toLowerCase()}`); image.alt = payload.name; body = image;
  } else if (payload.kind === "audio" || payload.kind === "video") {
    const types: Record<string, string> = { mp3: "audio/mpeg", wav: "audio/wav", m4a: "audio/mp4", ogg: "audio/ogg", flac: "audio/flac", mp4: "video/mp4", webm: "video/webm", mov: "video/quicktime" };
    const media = element(payload.kind) as HTMLMediaElement;
    media.controls = true; media.preload = "metadata"; media.src = local(buffer, types[payload.name.split(".").pop()!.toLowerCase()]);
    if (media instanceof HTMLVideoElement) media.playsInline = true;
    media.onerror = fail; body = media;
  } else {
    const value = readText(buffer); const lines = payload.peek ? value.split("\n").slice(0, 12).join("\n") : value;
    body = /\.(md|markdown)$/i.test(payload.name) ? markdown(lines) : code(lines);
  }
  root.replaceChildren(body); root.dataset.state = "ready";
}
window.addEventListener("pagehide", () => made.splice(0).forEach((url) => URL.revokeObjectURL(url)), { once: true });
void show().catch(fail);
