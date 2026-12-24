/*
 * Reads books (.epub), notebooks (.ipynb) and what a zip holds. A book and a notebook carry web pages;
 * only their words, tables and pictures are taken, each element made anew without its attributes.
 */
import { all, attr, beside, picturesByName, readText, Zip } from "./officeRead.ts";

const KEPT = new Set(
  "p h1 h2 h3 h4 h5 h6 ul ol li dl dt dd blockquote em strong i b u s del ins sub sup small br hr pre code kbd mark table caption thead tbody tfoot tr th td figure figcaption div section article ruby rt rp".split(" "),
);
const DROPPED = new Set(
  "script style head title template noscript iframe object embed audio video form input button select textarea math".split(" "),
);

type Source = (src: string) => Promise<string | undefined>;
/** The safe part of a page: `image` gives a local address for a picture, or nothing. */
export async function cleanPage(node: Node, image: Source, into: Node = document.createDocumentFragment()) {
  for (const child of Array.from(node.childNodes)) {
    if (child.nodeType === 3) into.appendChild(document.createTextNode(child.textContent ?? ""));
    if (child.nodeType !== 1) continue;
    const from = child as Element;
    const name = from.localName.toLowerCase();
    if (DROPPED.has(name)) continue;
    if (name === "img" || name === "image") {
      const src = await image(attr(from, "src") ?? attr(from, "href") ?? "");
      if (!src) continue;
      const made = document.createElement("img");
      made.src = src;
      made.alt = from.getAttribute("alt") ?? "";
      into.appendChild(made);
      continue;
    }
    let made = into;
    const href = from.getAttribute("href") ?? "";
    if (name === "a" && /^(https?:|mailto:)/i.test(href)) {
      made = document.createElement("a");
      (made as HTMLAnchorElement).href = href;
      (made as HTMLAnchorElement).rel = "noopener noreferrer";
    } else if (KEPT.has(name)) {
      made = document.createElement(name);
      for (const span of ["colspan", "rowspan"]) {
        const count = Number(from.getAttribute(span));
        if (count > 1 && count < 100) (made as Element).setAttribute(span, String(count));
      }
    }
    await cleanPage(from, image, made);
    if (made !== into) into.appendChild(made);
  }
  return into;
}

export async function readBook(data: ArrayBuffer) {
  const zip = new Zip(new Uint8Array(data));
  const container = await zip.xml("META-INF/container.xml");
  const part = container && attr(all(container, "rootfile")[0], "full-path");
  const book = part && (await zip.xml(part));
  if (!book) throw new Error("Not a book");
  const files = new Map(all(book, "item").map((item) => [attr(item, "id"), attr(item, "href") ?? ""]));
  const pictures = new Map<string, Promise<string | undefined>>();
  const whole = document.createDocumentFragment();
  for (const entry of all(book, "itemref")) {
    const href = files.get(attr(entry, "idref"));
    if (!href) continue;
    const name = beside(part, unescaped(href));
    const source = await zip.blob(name);
    if (!source) continue;
    const text = await source.text();
    // Read as HTML when it is not the XML it should be.
    let page = new DOMParser().parseFromString(text, "application/xhtml+xml");
    if (page.querySelector("parsererror")) page = new DOMParser().parseFromString(text, "text/html");
    const chapter = document.createElement("section");
    await cleanPage(
      page.querySelector("body") ?? page.documentElement,
      (src) => {
        const file = beside(name, unescaped(src));
        if (!pictures.has(file)) pictures.set(file, load(file));
        return pictures.get(file)!;
      },
      chapter,
    );
    if (chapter.textContent?.trim() || chapter.querySelector("img")) whole.append(chapter);
  }
  if (!whole.childElementCount) throw new Error("An empty book");
  return whole;
  async function load(file: string) {
    const type = picturesByName[file.split(".").pop()!.toLowerCase()];
    const blob = type && (await zip.blob(file, type));
    return blob ? URL.createObjectURL(blob) : undefined;
  }
}
const unescaped = (href: string) => {
  const path = href.split("#")[0];
  try {
    return decodeURIComponent(path);
  } catch {
    return path;
  }
};

/** The files in a zip, in the order of their names. */
export function readArchive(data: ArrayBuffer) {
  return [...new Zip(new Uint8Array(data)).entries]
    .filter(([name]) => !name.endsWith("/") && !/(^|\/)(__MACOSX\/|\.DS_Store$)/.test(name))
    .map(([name, { full }]) => ({ name, size: full }))
    .sort((a, b) => a.name.localeCompare(b.name, undefined, { numeric: true }));
}

export type Piece =
  | { kind: "markdown" | "code" | "output" | "error"; text: string }
  | { kind: "picture"; type: string; data: string }
  | { kind: "page"; html: string };
const joined = (text: unknown) => (Array.isArray(text) ? text.join("") : typeof text === "string" ? text : "");
export function readNotebook(data: ArrayBuffer): Piece[] {
  const book = JSON.parse(readText(data));
  // Before version 4 the cells sat in worksheets.
  const cells = book.cells ?? book.worksheets?.flatMap((sheet: any) => sheet.cells ?? []);
  if (!Array.isArray(cells)) throw new Error("Not a notebook");
  const pieces: Piece[] = [];
  const add = (kind: "markdown" | "code" | "output" | "error", text: string) => {
    if (text.trim()) pieces.push({ kind, text: text.replace(/\n+$/, "") });
  };
  for (const cell of cells) {
    add(cell.cell_type === "markdown" ? "markdown" : cell.cell_type === "code" ? "code" : "output", joined(cell.source ?? cell.input));
    for (const output of cell.outputs ?? []) {
      const shown = output.data ?? output;
      const type = ["image/png", "image/jpeg"].find((type) => shown[type]);
      if (type) pieces.push({ kind: "picture", type, data: joined(shown[type]).replace(/\s/g, "") });
      else if (output.output_type === "error")
        // Colours for a terminal.
        add("error", joined((output.traceback ?? []).map((line: string) => `${line}\n`)).replace(/\u001b\[[\d;]*m/g, ""));
      else if (shown["text/html"]) pieces.push({ kind: "page", html: joined(shown["text/html"]) });
      else add("output", joined(shown["text/plain"] ?? shown.text).replace(/\u001b\[[\d;]*m/g, ""));
    }
  }
  return pieces;
}
