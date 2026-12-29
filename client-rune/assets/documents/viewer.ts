// The React workbench's local document readers; this surface has no account/API bridge.
import { picturesByName, readDelimited, readOpenSheets, readOpenSlides, readOpenText, readSheets, readText, readWord } from "../../../shared/officeRead.ts";
import type { Block, Cell, Run, Sheet } from "../../../shared/officeRead.ts";
import { readOldSheets, readOldSlides, readOldWord, readRtf } from "../../../shared/oldOffice.ts";
import { readSlides } from "../../../shared/slideRead.ts";
import type { Line, Shape, Slide } from "../../../shared/slideRead.ts";
import { cleanPage, readArchive, readBook, readNotebook } from "../../../shared/webRead.ts";
import { groundFor } from "./ground.ts";
import { micromark } from "micromark";
import { gfm, gfmHtml } from "micromark-extension-gfm";

type Payload = {
  name: string; kind: string; data: string;
  labels: { failed: string; empty: string; rows: string; sheet: string; noFiles: string };
};
const payload: Payload = JSON.parse(document.getElementById("payload")!.textContent!);
const extension = payload.name.split(".").pop()!.toLowerCase();
const root = document.getElementById("document")!;
const made: string[] = [];
const unpack = (base64: string) => Uint8Array.from(atob(base64), (c) => c.charCodeAt(0));
const bytes = unpack(payload.data);
const buffer = bytes.buffer;

function element(tag: keyof HTMLElementTagNameMap, className = "", value?: string) {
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
    if (run.underline) { const next = element("u"); next.append(node); node = next; }
    if (run.strike) { const next = element("s"); next.append(node); node = next; }
    if (run.size) node.style.fontSize = `${run.size.toFixed(2)}em`;
    const href = safeLink(run.href);
    if (href) {
      const anchor = element("a") as HTMLAnchorElement;
      anchor.href = href; anchor.rel = "noopener noreferrer"; anchor.append(node); node = anchor;
    }
    parent.append(node);
  }
}
function table(rows: Cell[][]) {
  const wrap = element("div", "ui-tablewrap");
  const table = element("table", "ui-table"); table.setAttribute("data-text", "");
  const body = element("tbody");
  for (const cells of rows) {
    const row = element("tr");
    for (const cell of cells) {
      const made = element("td", "", typeof cell === "string" ? cell : undefined);
      if (typeof cell !== "string") made.append(...blocks(cell).childNodes);
      row.append(made);
    }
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
      if (block.level) list.style.marginLeft = `${block.level * 1.6}em`;
      for (const item of block.items) { const li = element("li"); runs(li, item); list.append(li); }
      wrap.append(list);
    } else {
      const tag = block.tag === "h1" ? "h1" : block.tag === "h2" ? "h2" : block.tag === "h3" ? "h3" : "p";
      const line = element(tag, block.label ? "ui-numbered" : "");
      if (block.label) line.append(element("span", "ui-number", block.label));
      const said = block.label ? element("span") : line;
      runs(said, block.runs);
      if (said !== line) line.append(said);
      if (block.level) line.style.marginLeft = `${block.level * 1.6}em`;
      if (block.align) line.style.textAlign = block.align;
      wrap.append(line);
    }
  }
  return wrap;
}
const rowsNote = (count: number) => element("p", "ui-note", payload.labels.rows.replace("{0}", String(count)));
function paper(body: HTMLElement) {
  const wrap = element("div", "ui-filepaper");
  wrap.append(body); return wrap;
}
// Lengths on a slide are shares of its width, so it draws the same at every size.
function drawn({ width, height, fill, shapes }: Slide) {
  const slide = element("div", "ui-slide");
  slide.style.aspectRatio = `${width} / ${height}`;
  slide.style.background = fill;
  const points = (value: number) => `${((value * 100) / width).toFixed(3)}cqw`;
  const words = ({ runs: said, size, align, bullet, indent, mark: from }: Line, title?: boolean) => {
    const line = element(title ? "h2" : "p");
    line.style.fontSize = points(size);
    line.style.textAlign = align ?? "";
    line.style.paddingLeft = points(bullet ? Math.max(indent, from + size) : indent);
    if (bullet) {
      const mark = element("span", "ui-slide-bullet", bullet);
      mark.style.left = points(from);
      mark.style.color = said.find((run) => run.color)?.color ?? "";
      line.append(mark);
    }
    for (const run of said) {
      const { size: own, color, ...rest } = run;
      runs(line, [rest]);
      const node = line.lastChild as HTMLElement;
      if (own) node.style.fontSize = points(own);
      if (color) node.style.color = color;
    }
    if (!said.length) line.append(element("br"));
    return line;
  };
  const draw = (shape: Shape) => {
    const box = element("div", "ui-slide-box");
    const style = box.style;
    [style.left, style.top, style.width, style.height] = [shape.x, shape.y, shape.w, shape.h].map((part) => `${(part * 100).toFixed(3)}%`);
    if (shape.turn) style.rotate = `${shape.turn}deg`;
    if (shape.fill) style.background = shape.fill;
    if (shape.corner) style.borderRadius = shape.corner === "ellipse" ? "50%" : points(Math.min(shape.w * width, shape.h * height) / 6);
    if (shape.stroke) {
      const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
      const line = document.createElementNS("http://www.w3.org/2000/svg", "line");
      const [from, to] = shape.stroke === "down" ? ["0", "100%"] : ["100%", "0"];
      for (const [name, value] of Object.entries({ x1: "0", y1: from, x2: "100%", y2: to, stroke: shape.edge!.color })) line.setAttribute(name, value);
      line.style.strokeWidth = points(shape.edge!.width);
      svg.append(line); box.append(svg);
    } else if (shape.edge) style.outline = `${points(shape.edge.width)} solid ${shape.edge.color}`;
    if (shape.image?.startsWith("blob:")) {
      made.push(shape.image);
      const image = element("img") as HTMLImageElement; image.src = shape.image; image.alt = "";
      if (shape.flip) image.style.scale = "-1 1";
      box.append(image);
    }
    if (shape.lines) {
      const text = element("div", "ui-slide-text");
      text.style.padding = (shape.inset ?? []).map(points).join(" ");
      text.style.justifyContent = shape.anchor === "ctr" ? "center" : shape.anchor === "b" ? "flex-end" : "flex-start";
      text.append(...shape.lines.map((line) => words(line, shape.title && line.runs.length > 0)));
      if (shape.loose) style.overflow = "auto";
      box.append(text);
    }
    if (shape.rows) {
      const grid = table(shape.rows);
      grid.style.fontSize = points(12);
      grid.querySelectorAll("tr").forEach((row, at) => Array.from(row.cells).forEach((cell, index) => {
        const size = shape.sizes?.[at][index];
        if (size) cell.style.fontSize = points(size);
      }));
      // Not counting the row that names the columns.
      if (shape.cut) grid.append(rowsNote(shape.rows.length - 1));
      box.append(grid);
    }
    return box;
  };
  slide.append(...shapes.map(draw));
  return slide;
}
function deck(slides: HTMLElement[]) {
  if (!slides.length) throw new Error("No slides");
  const wrap = element("div", "ui-slides");
  wrap.append(...slides); return wrap;
}
// Slides whose layout the file does not give as boxes: their words, on a card of the usual shape.
const plainSlide = (items: Block[]) => { const card = paper(blocks(items)); card.classList.add("ui-slide-plain"); return card; };
function sheets(items: Sheet[]) {
  if (!items.length) return element("p", "ui-note", payload.labels.empty);
  const wrap = element("div");
  const content = element("div");
  const show = (index: number) => {
    const sheet = items[index]; content.replaceChildren(table(sheet.rows));
    if (sheet.cut) content.append(rowsNote(sheet.rows.length));
  };
  if (items.length > 1) {
    const tabs = element("div", "ui-tabs"); tabs.setAttribute("role", "tablist"); tabs.setAttribute("aria-label", payload.labels.sheet);
    items.forEach((sheet, index) => {
      const button = element("button", "", sheet.name || String(index + 1)); button.setAttribute("role", "tab");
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
  const pre = element("pre"); pre.append(element("code", "", value)); wrap.append(pre); return wrap;
}
function markdown(value: string) {
  // Raw HTML is escaped by micromark. CSP prevents remote requests even before this filter.
  // What a page says about itself, between its first two lines of dashes, is not text either.
  value = value.replace(/^\ufeff?---\r?\n([\s\S]*?)\r?\n---[ \t]*(?=\r?\n|$)/, "```yaml\n$1\n```\n");
  const parsed = new DOMParser().parseFromString(micromark(value, { extensions: [gfm()], htmlExtensions: [gfmHtml()] }), "text/html");
  for (const image of parsed.querySelectorAll("img")) image.replaceWith(document.createTextNode(image.getAttribute("alt") || image.getAttribute("src") || ""));
  for (const anchor of parsed.querySelectorAll("a")) {
    const href = safeLink(anchor.getAttribute("href") || "");
    if (!href) anchor.removeAttribute("href");
    else { anchor.href = href; anchor.rel = "noopener noreferrer"; }
  }
  const wrap = element("div", "ui-markdown"); wrap.append(...Array.from(parsed.body.childNodes)); return framed(wrap);
}
/** Each table in a card of its own, so a wide one scrolls alone. */
function framed(page: HTMLElement) {
  for (const grid of page.querySelectorAll("table:not(table table)")) {
    const wrap = element("div", "ui-tablewrap"); grid.replaceWith(wrap); wrap.append(grid);
  }
  return page;
}
// A page inside a file: only pictures it carries itself.
async function web(source: string) {
  const page = new DOMParser().parseFromString(source, "text/html");
  const wrap = element("div", "ui-markdown");
  await cleanPage(page.body, async (src) => {
    const [, type, data] = /^data:(image\/(?:png|jpeg|gif|webp));base64,([\w+/=\s]+)$/i.exec(src) ?? [];
    return data && local(unpack(data.replace(/\s/g, "")), type);
  }, wrap);
  return framed(wrap);
}
async function notebook() {
  const wrap = element("div", "ui-markdown");
  for (const piece of readNotebook(buffer)) {
    if (piece.kind === "markdown") wrap.append(...markdown(piece.text).childNodes);
    else if (piece.kind === "page") wrap.append(...(await web(piece.html)).childNodes);
    else if (piece.kind === "picture") {
      const image = element("img") as HTMLImageElement; image.src = local(unpack(piece.data), piece.type); image.alt = ""; wrap.append(image);
    } else { const pre = element("pre", `ui-cell-${piece.kind}`); pre.append(element("code", "", piece.text)); wrap.append(pre); }
  }
  return paper(wrap);
}
const bytesShown = (size: number) => {
  const step = size && Math.min(3, Math.floor(Math.log(size) / Math.log(1024)));
  return `${(size / 1024 ** step).toFixed(step ? 1 : 0)} ${["B", "KB", "MB", "GB"][step]}`;
};
async function word() {
  if (extension === "odt" || extension === "ott") return blocks(await readOpenText(buffer));
  if (extension === "rtf") return blocks(readRtf(buffer));
  if (extension !== "doc" && extension !== "dot") return blocks(await readWord(buffer));
  const old = await readOldWord(buffer);
  return old ? blocks(old) : web(readText(buffer));
}
async function workbook() {
  if (extension === "csv" || extension === "tsv") return readDelimited(readText(buffer), extension === "tsv" ? "\t" : ",");
  if (extension === "ods") return readOpenSheets(buffer);
  return extension.startsWith("xls") && extension.length > 3 ? readSheets(buffer) : readOldSheets(buffer);
}
async function picture() {
  const types: Record<string, string> = { ...picturesByName, bmp: "image/bmp", ico: "image/x-icon", avif: "image/avif", heic: "image/heic", heif: "image/heif", tif: "image/tiff", tiff: "image/tiff" };
  const image = element("img", "ui-file-image") as HTMLImageElement;
  image.alt = payload.name;
  image.src = local(buffer, types[extension]);
  await image.decode();
  if (extension === "svg" || extension === "ico") image.dataset.ground = groundFor(image);
  return image;
}
function fail() { root.replaceChildren(element("p", "ui-error", payload.labels.failed)); root.dataset.state = "failed"; }
async function show() {
  let body: HTMLElement;
  if (payload.kind === "word") body = paper(await word());
  else if (payload.kind === "sheet") body = sheets(await workbook());
  else if (payload.kind === "slides") {
    body = deck(extension === "ppt" || extension === "pps" ? (await readOldSlides(buffer)).map(plainSlide)
      : extension === "odp" ? (await readOpenSlides(buffer)).map(plainSlide)
      : (await readSlides(buffer)).map(drawn));
  } else if (payload.kind === "book") {
    const text = element("div", "ui-markdown"); text.append(await readBook(buffer)); body = paper(framed(text));
    text.querySelectorAll("img").forEach((image) => made.push(image.src));
  } else if (payload.kind === "notebook") body = await notebook();
  else if (payload.kind === "archive") {
    const files = readArchive(buffer);
    body = files.length ? table(files.map(({ name, size }) => [name, bytesShown(size)])) : element("p", "ui-note", payload.labels.noFiles);
    body.classList.add("ui-archive");
  } else if (payload.kind === "image" || payload.kind === "picture") {
    body = await picture();
  } else if (payload.kind === "audio" || payload.kind === "video") {
    const types: Record<string, string> = { mp3: "audio/mpeg", wav: "audio/wav", m4a: "audio/mp4", ogg: "audio/ogg", oga: "audio/ogg", opus: "audio/ogg", flac: "audio/flac", aac: "audio/aac", aif: "audio/aiff", aiff: "audio/aiff", m4v: "video/mp4", mp4: "video/mp4", webm: "video/webm", mov: "video/quicktime" };
    const media = payload.kind === "audio" ? document.createElement("audio") : document.createElement("video");
    media.controls = true; media.preload = "metadata"; media.src = local(buffer, types[extension]);
    if (media instanceof HTMLVideoElement) media.playsInline = true;
    media.onerror = fail; body = media;
  } else {
    const value = readText(buffer);
    body = /\.(md|markdown)$/i.test(payload.name) ? paper(markdown(value)) : code(value);
  }
  root.replaceChildren(body); root.dataset.state = "ready";
}
window.addEventListener("pagehide", () => made.splice(0).forEach((url) => URL.revokeObjectURL(url)), { once: true });
void show().catch(fail);
