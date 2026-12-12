/*
 * Reads Word, Excel and PowerPoint files in the page. They are zips of XML, the browser can inflate
 * and parse both, and nothing leaves the machine. This takes the words, tables and pictures, not
 * the layout: fonts, colours and where things sit on a slide are left behind.
 */
export type Run = {
  text: string;
  bold?: boolean;
  italic?: boolean;
  href?: string;
};
export type Block =
  | { tag: "h1" | "h2" | "h3" | "p"; runs: Run[] }
  | { tag: "ul"; items: Run[][] }
  | { tag: "table"; rows: string[][] }
  | { tag: "img"; src: string };
export type Sheet = { name: string; rows: string[][]; cut: boolean };

/** More than this is a lot to scroll, and a lot of DOM. */
const MAX_ROWS = 2000;
const MAX_ENTRY = 128 * 1024 * 1024;

type Entry = { method: number; start: number; size: number };
class Zip {
  private entries = new Map<string, Entry>();
  private bytes: Uint8Array;
  constructor(bytes: Uint8Array) {
    this.bytes = bytes;
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.length);
    let end = bytes.length - 22;
    while (end >= 0 && view.getUint32(end, true) !== 0x06054b50) end--;
    if (end < 0) throw new Error("Not a zip file");
    const count = view.getUint16(end + 10, true);
    let at = view.getUint32(end + 16, true);
    const names = new TextDecoder();
    for (let index = 0; index < count; index++) {
      const nameLength = view.getUint16(at + 28, true);
      const header = view.getUint32(at + 42, true);
      this.entries.set(
        names.decode(bytes.subarray(at + 46, at + 46 + nameLength)),
        {
          method: view.getUint16(at + 10, true),
          size: view.getUint32(at + 20, true),
          start:
            header +
            30 +
            view.getUint16(header + 26, true) +
            view.getUint16(header + 28, true),
        },
      );
      at +=
        46 +
        nameLength +
        view.getUint16(at + 30, true) +
        view.getUint16(at + 32, true);
    }
  }
  async blob(name: string, type = "") {
    const entry = this.entries.get(name);
    if (!entry) return null;
    const raw = this.bytes.slice(entry.start, entry.start + entry.size);
    if (entry.method === 0) return new Blob([raw], { type });
    // Counted as it comes out: the size in the header is only the file's word for it.
    const inflated = new Blob([raw])
      .stream()
      .pipeThrough(new DecompressionStream("deflate-raw"))
      .getReader();
    const parts: Uint8Array[] = [];
    let total = 0;
    for (;;) {
      const { done, value } = await inflated.read();
      if (done) break;
      total += value.length;
      if (total > MAX_ENTRY) throw new Error("File too large");
      parts.push(value);
    }
    return new Blob(parts as BlobPart[], { type });
  }
  async xml(name: string) {
    const blob = await this.blob(name);
    if (!blob) return null;
    return new DOMParser().parseFromString(
      await blob.text(),
      "application/xml",
    );
  }
}
const all = (node: Document | Element, name: string) =>
  Array.from(node.getElementsByTagNameNS("*", name));
const kids = (node: Element, ...names: string[]) =>
  Array.from(node.children).filter((kid) => names.includes(kid.localName));
const kid = (node: Element, name: string) => kids(node, name)[0];
const attr = (node: Element | undefined, name: string) =>
  node && Array.from(node.attributes).find((a) => a.localName === name)?.value;
/** `r:id`. A slide's entry also has a plain `id`, which means something else. */
const linkId = (node: Element | undefined) =>
  node &&
  Array.from(node.attributes).find((a) => a.localName === "id" && a.prefix)
    ?.value;
const beside = (from: string, target: string) => {
  const parts = target.startsWith("/") ? [] : from.split("/").slice(0, -1);
  for (const part of target.replace(/^\//, "").split("/"))
    if (part === "..") parts.pop();
    else parts.push(part);
  return parts.join("/");
};
/** Who an `r:id` points at, for one part of the file. */
async function links(zip: Zip, part: string) {
  const dir = part.split("/").slice(0, -1).join("/");
  const file = `${dir}/_rels/${part.split("/").pop()}.rels`;
  const found = new Map<string, string>();
  const doc = await zip.xml(file);
  for (const item of doc ? all(doc, "Relationship") : [])
    found.set(attr(item, "Id") ?? "", attr(item, "Target") ?? "");
  return { part, found };
}
const pictures: Record<string, string> = {
  png: "image/png",
  jpg: "image/jpeg",
  jpeg: "image/jpeg",
  gif: "image/gif",
  webp: "image/webp",
  svg: "image/svg+xml",
};
type Links = Awaited<ReturnType<typeof links>>;
async function picture(
  zip: Zip,
  rels: Links,
  id?: string,
): Promise<Block | null> {
  const target = rels.found.get(id ?? "");
  if (!target) return null;
  const type = pictures[target.split(".").pop()?.toLowerCase() ?? ""];
  // EMF and WMF, which only Office draws.
  if (!type) return null;
  const blob = await zip.blob(beside(rels.part, target), type);
  return blob && { tag: "img", src: URL.createObjectURL(blob) };
}
const on = (props: Element | undefined, name: string) => {
  const mark = props && kid(props, name);
  return !!mark && !["0", "false"].includes(attr(mark, "val") ?? "");
};
/** The text under a node, without the furigana Excel (rPh) and Word (rt) store beside it. */
const plain = (node: Element) =>
  all(node, "t")
    .filter((t) => !t.closest("rPh, rt"))
    .map((t) => t.textContent)
    .join("");
function wordRun(run: Element, href?: string): Run {
  const text = Array.from(run.children)
    .map((part) =>
      part.localName === "t"
        ? part.textContent
        : part.localName === "tab"
          ? "\t"
          : part.localName === "br"
            ? "\n"
            : part.localName === "ruby"
              ? plain(part)
              : "",
    )
    .join("");
  const props = kid(run, "rPr");
  return {
    text,
    bold: on(props, "b"),
    italic: on(props, "i"),
    href,
  };
}
const safeLink = (target?: string) =>
  target && /^(https?:|mailto:)/i.test(target) ? target : undefined;
export async function readWord(data: ArrayBuffer): Promise<Block[]> {
  const zip = new Zip(new Uint8Array(data));
  const part = "word/document.xml";
  // Unpacked side by side.
  const [doc, rels, styles] = await Promise.all([
    zip.xml(part),
    links(zip, part),
    zip.xml("word/styles.xml"),
  ]);
  const body = doc && all(doc, "body")[0];
  if (!body) throw new Error("Not a Word document");
  // Word's own style ids are localized ("1" in Chinese Word); the names are not.
  const headings = new Map<string, number>();
  for (const style of styles ? all(styles, "style") : []) {
    const name = attr(kid(style, "name"), "val")?.toLowerCase() ?? "";
    const level =
      name === "title" ? 1 : Number(/^heading (\d)/.exec(name)?.[1]);
    if (level) headings.set(attr(style, "styleId") ?? "", level);
  }
  const blocks: Block[] = [];
  const read = async (node: Element) => {
    if (node.localName === "tbl") {
      blocks.push({
        tag: "table",
        rows: kids(node, "tr").map((row) =>
          kids(row, "tc").map((cell) =>
            all(cell, "p").map(plain).join("\n"),
          ),
        ),
      });
      return;
    }
    const props = kid(node, "pPr");
    const level = headings.get(attr(kid(props ?? node, "pStyle"), "val") ?? "");
    const runs: Run[] = [];
    for (const part of Array.from(node.children)) {
      if (part.localName === "hyperlink")
        for (const run of kids(part, "r"))
          runs.push(wordRun(run, safeLink(rels.found.get(linkId(part) ?? ""))));
      if (part.localName !== "r") continue;
      runs.push(wordRun(part));
      for (const blip of all(part, "blip")) {
        const image = await picture(zip, rels, attr(blip, "embed"));
        if (image) blocks.push(image);
      }
    }
    if (!runs.some((run) => run.text.trim())) return;
    const last = blocks.at(-1);
    if (props && kid(props, "numPr")) {
      if (last?.tag === "ul") last.items.push(runs);
      else blocks.push({ tag: "ul", items: [runs] });
    } else {
      const tag = level ? (`h${Math.min(level, 3)}` as "h1") : "p";
      blocks.push({ tag, runs });
    }
  };
  for (const node of kids(body, "p", "tbl")) await read(node);
  return blocks;
}

/** Days since 1899-12-30, which is how Excel counts. */
const excelDate = (days: number) => {
  const time = new Date(Math.round((days - 25569) * 86400) * 1000);
  const [date, clock] = time.toISOString().split("T");
  return days % 1 ? `${date} ${clock.slice(0, 5)}` : date;
};
const column = (ref: string) =>
  [...(/^[A-Z]+/.exec(ref)?.[0] ?? "A")].reduce(
    (sum, letter) => sum * 26 + letter.charCodeAt(0) - 64,
    0,
  ) - 1;
export async function readSheets(data: ArrayBuffer): Promise<Sheet[]> {
  const zip = new Zip(new Uint8Array(data));
  const part = "xl/workbook.xml";
  const [book, rels, shared, styles] = await Promise.all([
    zip.xml(part),
    links(zip, part),
    zip.xml("xl/sharedStrings.xml"),
    zip.xml("xl/styles.xml"),
  ]);
  if (!book) throw new Error("Not an Excel workbook");
  const strings = (shared ? all(shared, "si") : []).map(plain);
  // A date is a number with a date format on it, and that is all that tells them apart.
  const custom = new Set(
    (styles ? all(styles, "numFmt") : [])
      .filter((format) =>
        /[ymd]/i.test(
          (attr(format, "formatCode") ?? "").replace(/"[^"]*"|\[[^\]]*\]/g, ""),
        ),
      )
      .map((format) => attr(format, "numFmtId")),
  );
  const cellStyles = styles && all(styles, "cellXfs")[0];
  const dated = (cellStyles ? kids(cellStyles, "xf") : []).map((style) => {
    const id = attr(style, "numFmtId") ?? "0";
    const builtin = Number(id);
    return (builtin >= 14 && builtin <= 22) || custom.has(id);
  });
  const sheets: Sheet[] = [];
  for (const sheet of all(book, "sheet")) {
    if (attr(sheet, "state") === "hidden") continue;
    const target = rels.found.get(linkId(sheet) ?? "");
    const doc = target && (await zip.xml(beside(part, target)));
    if (!doc) continue;
    const rows = all(doc, "row");
    const table = rows.slice(0, MAX_ROWS).map((row) => {
      const cells: string[] = [];
      for (const cell of kids(row, "c")) {
        const kind = attr(cell, "t");
        const value = kid(cell, "v")?.textContent ?? "";
        const text =
          kind === "s"
            ? (strings[Number(value)] ?? "")
            : kind === "inlineStr"
              ? plain(cell)
              : kind === "b"
                ? value === "1"
                  ? "TRUE"
                  : "FALSE"
                : !kind && value && dated[Number(attr(cell, "s") ?? 0)]
                  ? excelDate(Number(value))
                  : value;
        cells[column(attr(cell, "r") ?? "A")] = text;
      }
      return Array.from(cells, (cell) => cell ?? "");
    });
    sheets.push({
      name: attr(sheet, "name") ?? "",
      rows: table,
      cut: rows.length > MAX_ROWS,
    });
  }
  return sheets;
}

export async function readSlides(data: ArrayBuffer): Promise<Block[][]> {
  const zip = new Zip(new Uint8Array(data));
  const part = "ppt/presentation.xml";
  const [deck, rels] = await Promise.all([zip.xml(part), links(zip, part)]);
  if (!deck) throw new Error("Not a presentation");
  const slides: Block[][] = [];
  for (const slide of all(deck, "sldId")) {
    const target = rels.found.get(linkId(slide) ?? "");
    const name = target && beside(part, target);
    if (!name) continue;
    const [doc, own] = await Promise.all([zip.xml(name), links(zip, name)]);
    const tree = doc && all(doc, "spTree")[0];
    if (!doc || !tree) continue;
    const blocks: Block[] = [];
    for (const shape of Array.from(tree.children)) {
      if (shape.localName === "pic") {
        const image = await picture(
          zip,
          own,
          attr(all(shape, "blip")[0], "embed"),
        );
        if (image) blocks.push(image);
      } else if (shape.localName === "graphicFrame") {
        const table = all(shape, "tbl")[0];
        if (table)
          blocks.push({
            tag: "table",
            rows: kids(table, "tr").map((row) =>
              kids(row, "tc").map((cell) =>
                all(cell, "t")
                  .map((t) => t.textContent)
                  .join(""),
              ),
            ),
          });
      } else if (shape.localName === "sp") {
        const place = attr(all(shape, "ph")[0], "type") ?? "";
        // The date, slide number and footer every slide repeats.
        if (["dt", "sldNum", "ftr"].includes(place)) continue;
        const title = place === "title" || place === "ctrTitle";
        const lines = all(shape, "p")
          .map((p) =>
            all(p, "t")
              .map((t) => t.textContent)
              .join(""),
          )
          .filter((line) => line.trim());
        if (title && lines.length)
          blocks.push({ tag: "h2", runs: [{ text: lines.join(" ") }] });
        else if (lines.length > 1)
          blocks.push({ tag: "ul", items: lines.map((text) => [{ text }]) });
        else if (lines.length)
          blocks.push({ tag: "p", runs: [{ text: lines[0] }] });
      }
    }
    slides.push(blocks);
  }
  return slides;
}

/**
 * Excel saves CSV in the system's encoding, which is UTF-8 almost nowhere: GBK in China,
 * Shift_JIS in Japan, Big5 in Taiwan, EUC-KR in Korea. `language` is the system's.
 */
export function readText(
  data: ArrayBuffer,
  language = globalThis.navigator?.language ?? "",
) {
  const [first, second] = new Uint8Array(data);
  if (first === 0xff && second === 0xfe)
    return new TextDecoder("utf-16le").decode(data);
  if (first === 0xfe && second === 0xff)
    return new TextDecoder("utf-16be").decode(data);
  const read = (encoding: string) => {
    try {
      return new TextDecoder(encoding, { fatal: true }).decode(data);
    } catch {
      return undefined;
    }
  };
  const count = (text: string, of: RegExp) => text.match(of)?.length ?? 0;
  const unicode = read("utf-8");
  if (unicode !== undefined) return unicode;
  // Japanese has kana. A Chinese file read as Shift_JIS is half-width katakana instead. Kana whose
  // bytes are a common traditional character in GBK (ぇま is 偉傑) tell nothing and do not count.
  const japanese = read("shift_jis");
  const kana =
    /(?![゜ぇっづなにのばまゃゅゆょわアォカゲゴジテトネビベホポマミムユラリロヴ])[\u3040-\u30ff]/g;
  if (japanese && count(japanese, kana) > count(japanese, /[\uff61-\uff9f]/g))
    return japanese;
  // Korean and Chinese bytes spell each other's text; only the system's language tells.
  const korean = language.startsWith("ko") && read("euc-kr");
  if (korean) return korean;
  // Traditional Chinese read as GB18030 lands in its private-use rows.
  const chinese = read("gb18030");
  if (chinese && !/[\ue000-\uf8ff]/.test(chinese)) return chinese;
  return read("big5") ?? chinese ?? new TextDecoder("gb18030").decode(data);
}
export function readDelimited(text: string, comma: string): Sheet[] {
  const rows: string[][] = [];
  let row: string[] = [];
  let cell = "";
  let quoted = false;
  for (let at = 0; at < text.length; at++) {
    const char = text[at];
    if (quoted) {
      if (char !== '"') cell += char;
      else if (text[at + 1] === '"') cell += text[++at];
      else quoted = false;
    } else if (char === '"') quoted = true;
    else if (char === comma) {
      row.push(cell);
      cell = "";
    } else if (char === "\n") {
      rows.push([...row, cell.replace(/\r$/, "")]);
      row = [];
      cell = "";
    } else cell += char;
  }
  if (cell || row.length) rows.push([...row, cell]);
  return [
    { name: "", rows: rows.slice(0, MAX_ROWS), cut: rows.length > MAX_ROWS },
  ];
}
