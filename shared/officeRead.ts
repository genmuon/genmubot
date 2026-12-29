/*
 * Reads Word, Excel and OpenDocument files in the page. They are zips of XML, the browser can inflate
 * and parse both, and nothing leaves the machine. This takes the words, their emphasis, tables and
 * pictures, not the page layout. `slideRead.ts` draws slides, `oldOffice.ts` reads what came before.
 */
export type Run = {
  text: string;
  bold?: boolean;
  italic?: boolean;
  underline?: boolean;
  strike?: boolean;
  /** Points while a file is read; times the document's usual size once `relative` has seen it. */
  size?: number;
  href?: string;
};
/** Plain words, or what else a cell holds. */
export type Cell = string | Block[];
export type Block =
  | {
      tag: "h1" | "h2" | "h3" | "p";
      runs: Run[];
      align?: "center" | "right";
      /** The number of a numbered paragraph, as the file counts it: `1.2`, `第一条`. */
      label?: string;
      level?: number;
    }
  | { tag: "ul"; items: Run[][]; level?: number }
  | { tag: "table"; rows: Cell[][] }
  | { tag: "img"; src: string };
export type Sheet = { name: string; rows: string[][]; cut: boolean };

/** More than this is a lot to scroll, and a lot of DOM. */
export const MAX_ROWS = 2000;
/** As wide as a sheet gets, and as many cells as are drawn: a few bytes can ask for any number of them. */
const MAX_COLUMNS = 16_384;
const MAX_CELLS = 512_000;
const MAX_ENTRY = 128 * 1024 * 1024;
/** What one file may unpack to in all, an entry counted every time it is read. */
const MAX_UNPACKED = 256 * 1024 * 1024;

type Entry = { method: number; start: number; size: number; full: number };
export class Zip {
  readonly entries = new Map<string, Entry>();
  private bytes: Uint8Array;
  private left = MAX_UNPACKED;
  private pictures = new Map<string, Promise<string | undefined>>();
  constructor(bytes: Uint8Array) {
    this.bytes = bytes;
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.length);
    let end = bytes.length - 22;
    while (end >= 0 && view.getUint32(end, true) !== 0x06054b50) end--;
    if (end < 0) throw new Error("Not a zip file");
    const count = view.getUint16(end + 10, true);
    let at = view.getUint32(end + 16, true);
    for (let index = 0; index < count; index++) {
      const nameLength = view.getUint16(at + 28, true);
      const header = view.getUint32(at + 42, true);
      // Unmarked names are in the system's encoding: GBK and Shift_JIS from a Windows archive.
      this.entries.set(
        readText(bytes.slice(at + 46, at + 46 + nameLength).buffer),
        {
          method: view.getUint16(at + 10, true),
          size: view.getUint32(at + 20, true),
          full: view.getUint32(at + 24, true),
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
    if (entry.method === 0) {
      this.spend(raw.length);
      return new Blob([raw], { type });
    }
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
      this.spend(value.length);
      if (total > MAX_ENTRY) throw new Error("File too large");
      parts.push(value);
    }
    return new Blob(parts as BlobPart[], { type });
  }
  private spend(bytes: number) {
    this.left -= bytes;
    if (this.left < 0) throw new Error("File too large");
  }
  /** A picture's local address, unpacked once however often the file shows it. */
  picture(name: string) {
    const type = picturesByName[name.split(".").pop()!.toLowerCase()];
    // EMF and WMF, which only Office draws.
    if (!type) return undefined;
    if (!this.pictures.has(name))
      this.pictures.set(name, this.blob(name, type).then((blob) => (blob ? URL.createObjectURL(blob) : undefined)));
    return this.pictures.get(name);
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
export const all = (node: Document | Element, name: string) =>
  Array.from(node.getElementsByTagNameNS("*", name));
export const kids = (node: Element | undefined, ...names: string[]) =>
  Array.from(node?.children ?? []).filter((kid) => names.includes(kid.localName));
export const kid = (node: Element | undefined, name: string): Element | undefined => kids(node, name)[0];
export const attr = (node: Element | undefined, name: string) =>
  node && Array.from(node.attributes).find((a) => a.localName === name)?.value;
/** `r:id`. A slide's entry also has a plain `id`, which means something else. */
export const linkId = (node: Element | undefined) =>
  node &&
  Array.from(node.attributes).find((a) => a.localName === "id" && a.prefix)
    ?.value;
export const beside = (from: string, target: string) => {
  const parts = target.startsWith("/") ? [] : from.split("/").slice(0, -1);
  for (const part of target.replace(/^\//, "").split("/"))
    if (part === "..") parts.pop();
    else parts.push(part);
  return parts.join("/");
};
/** Who an `r:id` points at, for one part of the file. */
export async function links(zip: Zip, part: string) {
  const dir = part.split("/").slice(0, -1).join("/");
  const file = `${dir}/_rels/${part.split("/").pop()}.rels`;
  const found = new Map<string, string>();
  const doc = await zip.xml(file);
  for (const item of doc ? all(doc, "Relationship") : [])
    found.set(attr(item, "Id") ?? "", attr(item, "Target") ?? "");
  return { part, found };
}
export const picturesByName: Record<string, string> = {
  png: "image/png",
  jpg: "image/jpeg",
  jpeg: "image/jpeg",
  gif: "image/gif",
  webp: "image/webp",
  svg: "image/svg+xml",
};
export type Links = Awaited<ReturnType<typeof links>>;
export async function picture(
  zip: Zip,
  rels: Links,
  id?: string,
): Promise<{ tag: "img"; src: string } | null> {
  const target = rels.found.get(id ?? "");
  const src = target && (await zip.picture(beside(rels.part, target)));
  return src ? { tag: "img", src } : null;
}
const on = (props: Element | undefined, name: string) => {
  const mark = props && kid(props, name);
  return !!mark && !["0", "false"].includes(attr(mark, "val") ?? "");
};
/** The text under a node, without the furigana Excel (rPh) and Word (rt) store beside it. */
export const plain = (node: Element) =>
  all(node, "t")
    .filter((t) => !t.closest("rPh, rt"))
    .map((t) => t.textContent)
    .join("");
function wordRun(run: Element, base: number, href?: string): Run {
  const text = Array.from(run.children)
    .map((part) =>
      part.localName === "t"
        ? part.textContent
        : part.localName === "tab"
          ? "\t"
          : part.localName === "br"
            ? "\n"
            : part.localName === "noBreakHyphen"
              ? "-"
              : part.localName === "ruby"
                ? plain(part)
                : "",
    )
    .join("");
  const props = kid(run, "rPr");
  const line = attr(props && kid(props, "u"), "val");
  return {
    text,
    bold: on(props, "b"),
    italic: on(props, "i"),
    underline: !!line && line !== "none",
    strike: on(props, "strike"),
    size: Number(attr(props && kid(props, "sz"), "val")) / 2 || base,
    href,
  };
}
/** Adds a run, or its text to the last one when both look the same, so a word stays in one piece. */
export function addRun(runs: Run[], run: Run) {
  const last = runs.at(-1);
  if (
    last &&
    (["bold", "italic", "underline", "strike"] as const).every((name) => !last[name] === !run[name]) &&
    last.size === run.size &&
    last.href === run.href
  )
    last.text += run.text;
  else runs.push(run);
}
export const safeLink = (target?: string) =>
  target && /^(https?:|mailto:)/i.test(target) ? target : undefined;

/** Sizes as times the size most of the document's words have, left out where they are that size. */
export function relative(blocks: Block[]) {
  const runs: Run[] = [];
  const words = new Map<number, number>();
  const visit = (items: Block[]) => {
    for (const block of items) {
      if (block.tag === "table")
        for (const cell of block.rows.flat())
          if (typeof cell !== "string") visit(cell);
      if (block.tag === "ul") runs.push(...block.items.flat());
      if (!("runs" in block)) continue;
      // A heading's tag sets its size.
      if (block.tag === "p") runs.push(...block.runs);
      else for (const run of block.runs) delete run.size;
    }
  };
  visit(blocks);
  for (const { size, text } of runs)
    if (size) words.set(size, (words.get(size) ?? 0) + text.length);
  const usual = [...words].sort((a, b) => b[1] - a[1])[0]?.[0];
  for (const run of runs) {
    const times = usual && run.size ? run.size / usual : 1;
    if (Math.abs(times - 1) < 0.05) delete run.size;
    else run.size = Math.min(2.4, Math.max(0.7, times));
  }
  return blocks;
}

const HAN = "〇一二三四五六七八九";
const roman = (count: number) =>
  Object.entries({ m: 1000, cm: 900, d: 500, cd: 400, c: 100, xc: 90, l: 50, xl: 40, x: 10, ix: 9, v: 5, iv: 4, i: 1 }).reduce(
    (text, [letters, worth]) => {
      const times = Math.floor(count / worth);
      count -= times * worth;
      return text + letters.repeat(times);
    },
    "",
  );
/** A list number the way Word's `numFmt` spells it. */
function numeral(count: number, format: string): string {
  if (format === "none") return "";
  if (/roman/i.test(format) && count < 4000)
    return format.startsWith("upper") ? roman(count).toUpperCase() : roman(count);
  if (/letter/i.test(format) && count > 0) {
    const letter = String.fromCharCode(97 + ((count - 1) % 26)).repeat(Math.ceil(count / 26));
    return format.startsWith("upper") ? letter.toUpperCase() : letter;
  }
  if (/chinese|taiwanese|japaneseCounting|ideographTraditional/i.test(format) && count < 100) {
    const [tens, ones] = [Math.floor(count / 10), count % 10];
    if (!tens) return HAN[ones];
    return `${tens > 1 ? HAN[tens] : ""}十${ones ? HAN[ones] : ""}`;
  }
  if (/enclosedCircle/i.test(format) && count > 0 && count < 21) return String.fromCharCode(0x245f + count);
  return format === "decimalZero" ? String(count).padStart(2, "0") : String(count);
}
/** Counts a file's numbered paragraphs; undefined for a bullet. */
function numbering(doc: Document | null) {
  const shapes = new Map((doc ? all(doc, "abstractNum") : []).map((shape) => [attr(shape, "abstractNumId"), shape]));
  const lists = new Map((doc ? all(doc, "num") : []).map((num) => [attr(num, "numId"), num]));
  // Lists of one shape count on from each other, unless a list says where its levels start.
  const begun = new Set<string | undefined>();
  const counts = new Map<string, number[]>();
  return (list: string | undefined, level: number) => {
    const id = attr(kid(lists.get(list), "abstractNumId"), "val") ?? "";
    const levels = shapes.get(id) ? kids(shapes.get(id)!, "lvl") : [];
    const format = (at: number) => attr(kid(levels[at], "numFmt"), "val") ?? "decimal";
    if (!levels[level] || format(level) === "bullet") return undefined;
    const count = counts.get(id) ?? [];
    counts.set(id, count);
    const starts = new Map(
      kids(lists.get(list), "lvlOverride").flatMap((own) => {
        const from = attr(kid(own, "startOverride"), "val");
        return from === undefined ? [] : [[Number(attr(own, "ilvl")) || 0, Number(from)]];
      }),
    );
    if (!begun.has(list)) count.length = Math.min(count.length, ...starts.keys());
    begun.add(list);
    const start = (at: number) => starts.get(at) ?? Number(attr(kid(levels[at], "start"), "val") ?? 1);
    for (let at = 0; at < level; at++) count[at] ??= start(at);
    count[level] = count[level] === undefined ? start(level) : count[level] + 1;
    count.length = level + 1;
    return (attr(kid(levels[level], "lvlText"), "val") ?? "").replace(/%(\d)/g, (_, digit) =>
      levels[digit - 1] ? numeral(count[digit - 1] ?? 1, format(digit - 1)) : "",
    );
  };
}

export async function readWord(data: ArrayBuffer): Promise<Block[]> {
  const zip = new Zip(new Uint8Array(data));
  const part = "word/document.xml";
  // Unpacked side by side.
  const [doc, rels, styles, numbers] = await Promise.all([
    zip.xml(part),
    links(zip, part),
    zip.xml("word/styles.xml"),
    zip.xml("word/numbering.xml"),
  ]);
  const body = doc && all(doc, "body")[0];
  if (!body) throw new Error("Not a Word document");
  // Word's own style ids are localized ("1" in Chinese Word); the names are not.
  const headings = new Map<string, number>();
  const styled = new Map<string, Element>();
  let base = 0;
  for (const style of styles ? all(styles, "style") : []) {
    const name = attr(kid(style, "name"), "val")?.toLowerCase() ?? "";
    const level =
      name === "title" ? 1 : Number(/^heading (\d)/.exec(name)?.[1]);
    const id = attr(style, "styleId") ?? "";
    if (level) headings.set(id, level);
    const numbered = kid(kid(style, "pPr") ?? style, "numPr");
    if (numbered) styled.set(id, numbered);
    if (name === "normal") base = Number(attr(all(style, "sz")[0], "val")) / 2;
  }
  base ||= Number(attr(styles ? all(styles, "docDefaults").flatMap((d) => all(d, "sz"))[0] : undefined, "val")) / 2 || 10;
  const label = numbering(numbers);

  // What a run draws itself: not the copy kept for old Word, nor what a text box inside it draws.
  const drawn = (run: Element, name: string) =>
    all(run, name).filter((found) => found.closest("r") === run && !found.closest("Fallback"));
  const inline = async (node: Element, into: Block[], runs: Run[], href?: string) => {
    for (const part of Array.from(node.children)) {
      if (part.localName === "r") {
        runs.push(wordRun(part, base, href));
        for (const blip of [...drawn(part, "blip"), ...drawn(part, "imagedata")]) {
          const image = await picture(zip, rels, attr(blip, "embed") ?? linkId(blip));
          if (image) into.push(image);
        }
        for (const box of drawn(part, "txbxContent")) await read(box, into);
      } else if (part.localName === "hyperlink")
        await inline(part, into, runs, safeLink(rels.found.get(linkId(part) ?? "")));
      else if (/^oMath/.test(part.localName)) runs.push({ text: plain(part) });
      // Text that was typed with changes tracked, and what wraps fields and content controls.
      else if (["ins", "moveTo", "smartTag", "fldSimple", "sdt", "sdtContent", "customXml"].includes(part.localName))
        await inline(part, into, runs, href);
    }
  };
  const read = async (node: Element, blocks: Block[]) => {
    for (const part of Array.from(node.children)) {
      if (part.localName === "tbl") {
        const rows: Cell[][] = [];
        for (const row of kids(part, "tr")) {
          const cells: Cell[] = [];
          for (const cell of kids(row, "tc")) {
            const held: Block[] = [];
            await read(cell, held);
            const simple = held.every(
              (block) => block.tag === "p" && !block.label && !block.align &&
                block.runs.every((run) => !run.bold && !run.italic && !run.underline && !run.strike && !run.href),
            );
            cells.push(
              simple
                ? held.map((block) => ("runs" in block ? block.runs.map((run) => run.text).join("") : "")).join("\n")
                : held,
            );
            // The columns a wide cell covers, so the next one stays under its own heading.
            const span = Number(attr(kid(kid(cell, "tcPr") ?? cell, "gridSpan"), "val") ?? 1);
            for (let at = 1; at < Math.min(span, 64); at++) cells.push("");
          }
          rows.push(cells);
        }
        blocks.push({ tag: "table", rows });
      } else if (part.localName === "p") await paragraph(part, blocks);
      else if (["sdt", "sdtContent", "customXml", "ins", "moveTo"].includes(part.localName)) await read(part, blocks);
    }
  };
  const paragraph = async (node: Element, blocks: Block[]) => {
    const props = kid(node, "pPr");
    const style = attr(kid(props ?? node, "pStyle"), "val") ?? "";
    const heading = headings.get(style);
    const runs: Run[] = [];
    await inline(node, blocks, runs);
    if (!runs.some((run) => run.text.trim())) return;
    const own = props && kid(props, "numPr");
    const numbered = own ?? styled.get(style);
    const list = attr(numbered && (kid(numbered, "numId") ?? kid(styled.get(style) ?? numbered, "numId")), "val");
    const level = Math.min(8, Number(attr(numbered && kid(numbered, "ilvl"), "val") ?? 0));
    const number = numbered && list !== "0" ? label(list, level) : undefined;
    const last = blocks.at(-1);
    if (numbered && list !== "0" && number === undefined && !heading) {
      if (last?.tag === "ul" && (last.level ?? 0) === level) last.items.push(runs);
      else blocks.push({ tag: "ul", items: [runs], ...(level && { level }) });
      return;
    }
    const align = attr(kid(props ?? node, "jc"), "val");
    blocks.push({
      tag: heading ? (`h${Math.min(heading, 3)}` as "h1") : "p",
      runs,
      ...(align === "center" || align === "right" ? { align } : align === "end" ? { align: "right" } : {}),
      ...(number && { label: number }),
      ...(level && !heading && { level }),
    });
  };
  const blocks: Block[] = [];
  await read(body, blocks);
  return relative(blocks);
}

/** Days since 1899-12-30; before day 60, which is Excel's 29 February 1900, since 1899-12-31. */
const excelDate = (days: number) => {
  const time = new Date(Math.round(((days < 60 ? days + 1 : days) - 25569) * 86400) * 1000);
  const [real, clock] = time.toISOString().split("T");
  const date = days >= 60 && days < 61 ? "1900-02-29" : real;
  if (days < 1) return clock.slice(0, 5);
  return days % 1 ? `${date} ${clock.slice(0, 5)}` : date;
};
/** The number formats Excel names by number alone. 14 to 22 and 45 to 47 are its dates and times. */
const FORMATS: Record<number, string> = { 1: "0", 2: "0.00", 3: "#,##0", 4: "#,##0.00", 9: "0%", 10: "0.00%", 37: "#,##0", 38: "#,##0", 39: "#,##0.00", 40: "#,##0.00" };
export const formatOf = (id: number, custom: Map<number, string>) =>
  custom.get(id) ?? FORMATS[id] ?? ((id >= 14 && id <= 22) || (id >= 45 && id <= 47) ? "y" : "");
/** A stored number as its cell shows it: dates, percent, separators and decimals. */
export function shownNumber(value: number, format: string, from1904 = false) {
  const code = format.split(";")[0].replace(/"[^"]*"|\[[^\]]*\]|\\./g, "");
  if (/[ymdhs]|aaa|gg/i.test(code) && !/general/i.test(code) && value >= 0 && value < 2958466)
    return excelDate(value + (from1904 ? 1462 : 0));
  // Fifteen digits is all Excel keeps, so 0.1 + 0.2 is 0.3 and 28.499999999999996% is 28.5%.
  const kept = (number: number) => Number(number.toPrecision(15));
  // Fractions (`# ?/?`) and sections under a condition (`[>100]`) come as the plain number.
  if (!/[0#]/.test(code) || /e[+-]|[0#?] *\/ *[\d#?]/i.test(code) || /\[[<>=]/.test(format)) return String(kept(value));
  const percent = code.includes("%");
  const places = /\.([0#?]+)/.exec(code)?.[1] ?? "";
  // Each comma after the last digit before the point, or at the end, is a thousand.
  const thousands = /[0#?](,+)(?![,0#?])/.exec(code)?.[1].length ?? 0;
  return (
    kept((percent ? value * 100 : value) / 1000 ** thousands).toLocaleString("en-US", {
      minimumFractionDigits: places.replace(/[#?]/g, "").length,
      maximumFractionDigits: places.length,
      useGrouping: /[0#],[0#]/.test(code),
    }) + (percent ? "%" : "")
  );
}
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
  const custom = new Map(
    (styles ? all(styles, "numFmt") : []).map((format) => [
      Number(attr(format, "numFmtId")),
      attr(format, "formatCode") ?? "",
    ]),
  );
  const cellStyles = styles && all(styles, "cellXfs")[0];
  // How a number shows is all in its format: a date is a number too.
  const formats = (cellStyles ? kids(cellStyles, "xf") : []).map((style) =>
    formatOf(Number(attr(style, "numFmtId") ?? 0), custom),
  );
  const from1904 = ["1", "true"].includes(attr(all(book, "workbookPr")[0], "date1904") ?? "");
  const sheets: Sheet[] = [];
  for (const sheet of all(book, "sheet")) {
    if (attr(sheet, "state") === "hidden") continue;
    const target = rels.found.get(linkId(sheet) ?? "");
    const doc = target && (await zip.xml(beside(part, target)));
    if (!doc) continue;
    const rows = all(doc, "row");
    const table: string[][] = [];
    let left = MAX_CELLS;
    for (const row of rows.slice(0, MAX_ROWS)) {
      const cells: string[] = [];
      let next = 0;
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
                : (!kind || kind === "n") && value
                  ? shownNumber(Number(value), formats[Number(attr(cell, "s") ?? 0)] ?? "", from1904)
                  : value;
        // A cell that does not say where it is follows the one before.
        const ref = attr(cell, "r");
        const at = ref ? column(ref) : next;
        next = at + 1;
        if (at < MAX_COLUMNS) cells[at] = text;
      }
      left -= cells.length;
      if (left < 0) break;
      table.push(Array.from(cells, (cell) => cell ?? ""));
    }
    sheets.push({
      name: attr(sheet, "name") ?? "",
      rows: table,
      cut: rows.length > table.length,
    });
  }
  return sheets;
}

/** OpenDocument, as LibreOffice and WPS save it: text, sheets and slides share one body of XML. */
async function openDocument(data: ArrayBuffer) {
  const zip = new Zip(new Uint8Array(data));
  const [doc, common] = await Promise.all([zip.xml("content.xml"), zip.xml("styles.xml")]);
  const body = doc && all(doc, "body")[0]?.firstElementChild;
  if (!body) throw new Error("Not an OpenDocument file");
  // Comments sit inside the text they are about.
  for (const comment of all(body, "annotation")) comment.remove();
  const styles = new Map(
    [doc, common].flatMap((part) => (part ? all(part, "style") : [])).map((style) => [attr(style, "name"), style]),
  );
  const numbered = new Set(
    [doc, common]
      .flatMap((part) => (part ? all(part, "list-style") : []))
      .filter((style) => kid(style, "list-level-style-number"))
      .map((style) => attr(style, "name")),
  );
  const look = (node: Element, from: Run): Run => {
    const props = all(styles.get(attr(node, "style-name")) ?? node, "text-properties")[0];
    const set = (name: string, was: boolean | undefined, yes: RegExp) =>
      attr(props, name) === undefined ? was : yes.test(attr(props, name)!);
    return {
      text: "",
      bold: set("font-weight", from.bold, /bold|[6-9]00/),
      italic: set("font-style", from.italic, /italic|oblique/),
      underline: set("text-underline-style", from.underline, /^(?!none)/),
      strike: set("text-line-through-style", from.strike, /^(?!none)/),
      size: Number(/^([\d.]+)pt$/.exec(attr(props, "font-size") ?? "")?.[1]) || from.size,
      href: from.href,
    };
  };
  const inline = async (node: Element, from: Run, runs: Run[], into: Block[]) => {
    const say = (text: string) => runs.push({ ...from, text });
    for (const part of Array.from(node.childNodes)) {
      if (part.nodeType === 3) say((part.textContent ?? "").replace(/\s+/g, " "));
      if (part.nodeType !== 1) continue;
      const child = part as Element;
      const name = child.localName;
      if (name === "s") say(" ".repeat(Math.min(80, Number(attr(child, "c") ?? 1))));
      else if (name === "tab") say("\t");
      else if (name === "line-break") say("\n");
      else if (name === "a") await inline(child, { ...from, href: safeLink(attr(child, "href")) }, runs, into);
      else if (name === "frame" || name === "custom-shape" || name === "g") await frame(child, into);
      else if (!["note", "bookmark", "tracked-changes"].includes(name))
        await inline(child, look(child, from), runs, into);
    }
  };
  const frame = async (node: Element, into: Block[]) => {
    const src = await zip.picture((attr(kid(node, "image"), "href") ?? "").replace(/^\.\//, ""));
    if (src) into.push({ tag: "img", src });
    else await read(kid(node, "text-box") ?? node, into);
  };
  const text = (cell: Element) =>
    all(cell, "p").map((line) => (line.textContent ?? "").replace(/\s+/g, " ")).join("\n");
  // Files pad a sheet to its edges with one empty cell or row repeated thousands of times.
  const grid = (table: Element) => {
    const rows: string[][] = [];
    let left = MAX_CELLS;
    for (const row of all(table, "table-row").filter((row) => row.closest("table") === table)) {
      const filled: string[] = [];
      let width = 0;
      for (const cell of kids(row, "table-cell", "covered-table-cell")) {
        const said = text(cell);
        const from = width;
        width = Math.min(MAX_COLUMNS, width + Number(attr(cell, "number-columns-repeated") ?? 1));
        if (said) for (let at = from; at < width; at++) filled[at] = said;
      }
      const cells = Array.from(filled, (cell) => cell ?? "");
      const times = Number(attr(row, "number-rows-repeated") ?? 1);
      for (let at = 0; at < times && rows.length <= MAX_ROWS; at++) {
        left -= cells.length;
        if (left < 0) return { rows, cut: true };
        rows.push(cells);
      }
    }
    while (rows.length && !rows.at(-1)!.length) rows.pop();
    return { rows: rows.slice(0, MAX_ROWS), cut: rows.length > MAX_ROWS };
  };
  const read = async (node: Element, blocks: Block[], level = 0, bullet?: string) => {
    let count = 0;
    for (const part of Array.from(node.children)) {
      const name = part.localName;
      if (name === "p" || name === "h") {
        const runs: Run[] = [];
        await inline(part, look(part, { text: "" }), runs, blocks);
        if (!runs.some((run) => run.text.trim())) continue;
        const align = attr(all(styles.get(attr(part, "style-name")) ?? part, "paragraph-properties")[0], "text-align");
        const heading = name === "h" ? Math.min(3, Number(attr(part, "outline-level") ?? 1)) : 0;
        blocks.push({
          tag: heading ? (`h${heading}` as "h1") : "p",
          runs,
          ...(align === "center" ? { align } : align === "end" || align === "right" ? { align: "right" } : {}),
          ...(bullet && { label: bullet, level: level - 1 }),
        });
        // Only an item's first paragraph carries its mark.
        bullet = undefined;
      } else if (name === "list") {
        const ordered = numbered.has(attr(part, "style-name")) || (level > 0 && bullet !== "•");
        for (const item of kids(part, "list-item", "list-header"))
          await read(item, blocks, level + 1, ordered ? `${++count}.` : "•");
        count = 0;
      } else if (name === "table") blocks.push({ tag: "table", rows: grid(part).rows });
      else if (["frame", "custom-shape", "g"].includes(name)) await frame(part, blocks);
      else if (["section", "text-box", "index-body", "table-of-content"].includes(name)) await read(part, blocks);
    }
  };
  return { body, read, grid };
}
export async function readOpenText(data: ArrayBuffer) {
  const { body, read } = await openDocument(data);
  const blocks: Block[] = [];
  await read(body, blocks);
  return relative(blocks);
}
export async function readOpenSheets(data: ArrayBuffer): Promise<Sheet[]> {
  const { body, grid } = await openDocument(data);
  return kids(body, "table").map((table) => ({ name: attr(table, "name") ?? "", ...grid(table) }));
}
export async function readOpenSlides(data: ArrayBuffer) {
  const { body, read } = await openDocument(data);
  const slides: Block[][] = [];
  for (const page of kids(body, "page")) {
    const blocks: Block[] = [];
    await read(page, blocks);
    slides.push(relative(blocks));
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
    } else if (char === '"' && !cell) quoted = true;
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
