/*
 * Reads what offices kept before Office 2007, and still send: .doc, .xls, .ppt and .rtf. The words,
 * headings, tables and cell values come out as `officeRead.ts` gives them for the newer files.
 * Known limit: pictures in a .doc or .ppt, the numbers of a .doc's lists and where a .ppt's words sat
 * are left out, and so are files older than Office 97 or with a password.
 */
import { MAX_ROWS, addRun, formatOf, readDelimited, readSheets, readText, readWord, relative, safeLink, shownNumber } from "./officeRead.ts";
import type { Block, Cell, Run, Sheet } from "./officeRead.ts";

const starts = (bytes: Uint8Array, ...head: number[]) => head.every((byte, at) => bytes[at] === byte);
const COMPOUND = [0xd0, 0xcf, 0x11, 0xe0];

/** The streams of a compound file, the small file system both formats live in. */
function compound(bytes: Uint8Array) {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.length);
  const u32 = (at: number) => (at + 4 <= bytes.length ? view.getUint32(at, true) : 0xffffffff);
  const size = 1 << view.getUint16(30, true);
  const small = 1 << view.getUint16(32, true);
  if (size !== 512 && size !== 4096) throw new Error("Not a compound file");
  const sector = (id: number) => (id + 1) * size;
  const per = size / 4;
  const tables: number[] = [];
  for (let at = 0; at < 109; at++) tables.push(u32(76 + at * 4));
  // A chain that runs in a circle ends with the file's own length.
  const most = Math.ceil(bytes.length / size) + 1;
  for (let id = u32(68), left = most; id < 0xfffffffa && left--; id = u32(sector(id) + size - 4))
    for (let at = 0; at < per - 1; at++) tables.push(u32(sector(id) + at * 4));
  const next = (id: number) => u32(sector(tables[Math.floor(id / per)] ?? 0xfffffff0) + (id % per) * 4);
  const read = (from: number) => {
    const parts: Uint8Array[] = [];
    for (let id = from, left = most; id < 0xfffffffa && left--; id = next(id))
      parts.push(bytes.subarray(sector(id), sector(id) + size));
    const whole = new Uint8Array(parts.reduce((sum, part) => sum + part.length, 0));
    let at = 0;
    for (const part of parts) {
      whole.set(part, at);
      at += part.length;
    }
    return whole;
  };
  const directory = read(u32(48));
  const list = new DataView(directory.buffer);
  const entries = new Map<string, { start: number; length: number }>();
  let pool = new Uint8Array();
  for (let at = 0; at + 128 <= directory.length; at += 128) {
    const length = Math.max(0, list.getUint16(at + 64, true) - 2);
    const name = new TextDecoder("utf-16le").decode(directory.subarray(at, at + Math.min(64, length)));
    const entry = { start: list.getUint32(at + 116, true), length: list.getUint32(at + 120, true) };
    // The first entry is the root; there is no other.
    if (at === 0) pool = read(entry.start);
    else if (directory[at + 66] === 2 && !entries.has(name)) entries.set(name, entry);
  }
  const shorts = read(u32(60));
  const chain = new DataView(shorts.buffer);
  return (name: string) => {
    const entry = entries.get(name);
    if (!entry) return undefined;
    if (entry.length >= u32(56)) return read(entry.start).slice(0, entry.length);
    // The length is only the file's word for it: a stream is no longer than the pool all of them share.
    const whole = new Uint8Array(Math.min(entry.length, pool.length));
    for (let id = entry.start, at = 0; at < whole.length && id * 4 + 4 <= shorts.length; at += small) {
      whole.set(pool.subarray(id * small, id * small + Math.min(small, whole.length - at)), at);
      id = chain.getUint32(id * 4, true);
    }
    return whole;
  };
}

type Look = { bold?: boolean; italic?: boolean; underline?: boolean; strike?: boolean; size?: number; hidden?: boolean; deleted?: boolean };
type Place = { style: number; table?: boolean; rowEnd?: boolean; list?: boolean; level?: number; align?: number; outline?: number };

/** null for a file that only carries the name: a web page, which the caller shows as one. */
export async function readOldWord(data: ArrayBuffer): Promise<Block[] | null> {
  const bytes = new Uint8Array(data);
  if (starts(bytes, 0x50, 0x4b)) return readWord(data);
  if (starts(bytes, 0x7b, 0x5c, 0x72, 0x74)) return readRtf(data);
  if (!starts(bytes, ...COMPOUND)) return null;
  const stream = compound(bytes);
  const main = stream("WordDocument");
  if (!main) throw new Error("Not a Word document");
  const doc = new DataView(main.buffer);
  const flags = doc.getUint16(10, true);
  if (flags & 0x100) throw new Error("The document has a password");
  const side = stream(flags & 0x200 ? "1Table" : "0Table");
  if (!side) throw new Error("Not a Word document");
  const table = new DataView(side.buffer);

  // The text lies in pieces, each one byte or two bytes a letter.
  const length = doc.getUint32(0x4c, true);
  let at = doc.getUint32(0x1a2, true);
  while (side[at] === 1) at += 3 + table.getUint16(at + 1, true);
  if (side[at] !== 2) throw new Error("Not a Word document");
  const pieces = (table.getUint32(at + 1, true) - 4) / 12;
  at += 5;
  const latin = new TextDecoder("windows-1252");
  const wide = new TextDecoder("utf-16le");
  const text: string[] = [];
  const places: { from: number; file: number; step: number }[] = [];
  // Pieces may share text that was copied, so a document may have a few times more of it than its file,
  // but a small file does not grow huge.
  let room = main.length * 4 + (1 << 20);
  let count = 0;
  for (let piece = 0; piece < pieces && count < length; piece++) {
    const from = table.getUint32(at + piece * 4, true);
    const letters = Math.min(length, table.getUint32(at + piece * 4 + 4, true)) - from;
    const where = table.getUint32(at + (pieces + 1) * 4 + piece * 8 + 2, true);
    const narrow = (where & 0x40000000) !== 0;
    const file = narrow ? (where & 0x3fffffff) >> 1 : where;
    const held = main.subarray(file, file + letters * (narrow ? 1 : 2));
    if ((room -= held.length) < 0) throw new Error("Not a Word document");
    text.push((narrow ? latin : wide).decode(held));
    places.push({ from, file, step: narrow ? 1 : 2 });
    count += letters;
  }
  const whole = text.join("");

  // How runs and paragraphs look is filed by where they lie in the file, 512 bytes a page.
  const pages = <T>(plc: number, width: number, parse: (at: number) => T) => {
    const [from, size] = [doc.getUint32(plc, true), doc.getUint32(plc + 4, true)];
    const total = (size - 4) / 8;
    if (total * 512 > main.length) throw new Error("Not a Word document");
    const found: { start: number; end: number; is: T | undefined }[] = [];
    for (let page = 0; page < total; page++) {
      const start = (table.getUint32(from + (total + 1) * 4 + page * 4, true) & 0x3fffff) * 512;
      const rows = main[start + 511];
      for (let row = 0; row < rows; row++) {
        const offset = main[start + (rows + 1) * 4 + row * width] * 2;
        found.push({
          start: doc.getUint32(start + row * 4, true),
          end: doc.getUint32(start + row * 4 + 4, true),
          is: offset ? parse(start + offset) : undefined,
        });
      }
    }
    found.sort((a, b) => a.start - b.start);
    return (file: number) => {
      let [low, high] = [0, found.length - 1];
      while (low <= high) {
        const middle = (low + high) >> 1;
        if (file < found[middle].start) high = middle - 1;
        else if (file >= found[middle].end) low = middle + 1;
        else return found[middle].is;
      }
      return undefined;
    };
  };
  const changes = (at: number, end: number, apply: (code: number, value: number) => void) => {
    while (at + 2 < end) {
      const code = doc.getUint16(at, true);
      at += 2;
      const kind = code >> 13;
      const size = kind === 6 ? (code === 0xd608 ? doc.getUint16(at, true) + 1 : main[at] + 1) : [1, 1, 2, 4, 2, 2, 0, 3][kind];
      if (kind !== 6) apply(code, size === 1 ? main[at] : size >= 2 ? doc.getUint16(at, true) : 0);
      at += size;
    }
  };
  const looks = pages<Look>(0xfa, 1, (at) => {
    const look: Look = {};
    changes(at + 1, at + 1 + main[at], (code, value) => {
      if (code === 0x0835) look.bold = value === 1 || value === 0x81;
      if (code === 0x0836) look.italic = value === 1;
      if (code === 0x0837) look.strike = value === 1;
      if (code === 0x083c) look.hidden = value === 1;
      if (code === 0x0800) look.deleted = value === 1;
      if (code === 0x2a3e) look.underline = value !== 0;
      if (code === 0x4a43) look.size = value / 2;
    });
    return look;
  });
  const paragraphs = pages<Place>(0x102, 13, (at) => {
    const size = main[at] ? main[at] * 2 - 1 : main[at + 1] * 2;
    const from = main[at] ? at + 1 : at + 2;
    const place: Place = { style: doc.getUint16(from, true) };
    changes(from + 2, from + size, (code, value) => {
      if (code === 0x2416) place.table = value === 1;
      if (code === 0x2417) place.rowEnd = value === 1;
      if (code === 0x460b) place.list = value !== 0 && value !== 0xf801;
      if (code === 0x260a) place.level = value;
      if (code === 0x2403 || code === 0x2461) place.align = value;
      if (code === 0x2640) place.outline = value;
    });
    return place;
  });

  const blocks: Block[] = [];
  let rows: Cell[][] = [];
  let cells: string[] = [];
  let cell: string[] = [];
  let runs: Run[] = [];
  // Inside a field: 1 for its code, which is not text, 0 for its result.
  const fields: number[] = [];
  let piece = 0;
  const finish = () => {
    if (rows.length) blocks.push({ tag: "table", rows });
    rows = [];
  };
  for (let from = 0; from < whole.length; from++) {
    while (places[piece + 1] && places[piece + 1].from <= from) piece++;
    const file = places[piece].file + (from - places[piece].from) * places[piece].step;
    const letter = whole[from];
    if (letter === "\x13") fields.push(1);
    else if (letter === "\x14") fields[fields.length - 1] = 0;
    else if (letter === "\x15") fields.pop();
    else if (letter === "\r" || letter === "\x07" || letter === "\x0c") {
      const place = paragraphs(file) ?? { style: 0 };
      const said = runs.map((run) => run.text).join("");
      if (place.table || place.rowEnd) {
        if (place.rowEnd) {
          rows.push(cells);
          cells = [];
        } else {
          cell.push(said);
          if (letter === "\x07") {
            cells.push(cell.join("\n"));
            cell = [];
          }
        }
      } else {
        finish();
        const heading = place.style >= 1 && place.style <= 9 ? place.style : (place.outline ?? 9) < 9 ? place.outline! + 1 : 0;
        const last = blocks.at(-1);
        const level = Math.min(8, place.level ?? 0);
        if (!said.trim()) {
          // Blank lines only space the page.
        } else if (place.list && !heading) {
          if (last?.tag === "ul" && (last.level ?? 0) === level) last.items.push(runs);
          else blocks.push({ tag: "ul", items: [runs], ...(level && { level }) });
        } else
          blocks.push({
            tag: heading ? (`h${Math.min(3, heading)}` as "h1") : "p",
            runs,
            ...(place.align === 1 ? { align: "center" } : place.align === 2 ? { align: "right" } : {}),
          });
      }
      runs = [];
    } else if (!fields.includes(1)) {
      const { hidden, deleted, ...look } = looks(file) ?? {};
      const said = letter === "\x0b" ? "\n" : letter === "\x1e" ? "-" : letter < " " && letter !== "\t" ? "" : letter;
      if (!said || hidden || deleted) continue;
      look.size ??= 10;
      addRun(runs, { ...look, text: said });
    }
  }
  finish();
  return relative(blocks);
}
/** A workbook, or what banks and web shops call one: a web page, XML or tabs under the name .xls. */
export async function readOldSheets(data: ArrayBuffer): Promise<Sheet[]> {
  const bytes = new Uint8Array(data);
  if (starts(bytes, 0x50, 0x4b)) return readSheets(data);
  if (starts(bytes, ...COMPOUND)) return workbook(bytes);
  const text = readText(data);
  const from = (rows: string[][], name = "") => ({ name, rows: rows.slice(0, MAX_ROWS), cut: rows.length > MAX_ROWS });
  if (/<(\w+:)?Workbook[\s>]/.test(text)) {
    const book = new DOMParser().parseFromString(text, "application/xml");
    const named = (node: Document | Element, name: string) => Array.from(node.getElementsByTagNameNS("*", name));
    return named(book, "Worksheet").map((sheet) =>
      from(
        named(sheet, "Row").map((row) => {
          const cells: string[] = [];
          for (const cell of named(row, "Cell")) {
            const index = Number(cell.getAttribute("ss:Index"));
            while (index && cells.length < Math.min(index - 1, 1024)) cells.push("");
            cells.push(named(cell, "Data")[0]?.textContent ?? "");
          }
          return cells;
        }),
        sheet.getAttribute("ss:Name") ?? "",
      ),
    );
  }
  if (/<table[\s>]/i.test(text)) {
    const page = new DOMParser().parseFromString(text, "text/html");
    return Array.from(page.querySelectorAll("table"))
      .filter((table) => !table.querySelector("table"))
      .map((table) =>
        from(
          Array.from(table.querySelectorAll("tr"), (row) =>
            Array.from(row.querySelectorAll("th, td"), (cell) => (cell.textContent ?? "").replace(/\s+/g, " ").trim()),
          ),
        ),
      );
  }
  return readDelimited(text, text.includes("\t") ? "\t" : ",");
}

function workbook(bytes: Uint8Array): Sheet[] {
  const stream = compound(bytes);
  const book = stream("Workbook");
  if (!book) throw new Error("Not an Excel 97 workbook");
  const view = new DataView(book.buffer);
  const record = (at: number) => ({ kind: view.getUint16(at, true), from: at + 4, to: at + 4 + view.getUint16(at + 2, true) });
  /** Text that may run on into the records after its own; the break sets its width again. */
  const reader = (parts: { from: number; to: number }[]) => {
    let part = 0;
    let at = parts[0].from;
    const settle = () => {
      while (at >= parts[part].to && part < parts.length - 1) at = parts[++part].from;
    };
    const byte = () => {
      settle();
      return book[at++] ?? 0;
    };
    const short = () => byte() | (byte() << 8);
    const skip = (count: number) => {
      while (count > 0) {
        settle();
        const step = Math.min(count, Math.max(1, parts[part].to - at));
        at += step;
        count -= step;
      }
    };
    return (letters = short()) => {
      let flags = byte();
      const rich = flags & 8 ? short() : 0;
      const extra = flags & 4 ? short() | (short() << 16) : 0;
      let text = "";
      for (let index = 0; index < letters; index++) {
        if (at >= parts[part].to) {
          if (part === parts.length - 1) break;
          settle();
          flags = book[at++];
        }
        text += String.fromCharCode(flags & 1 ? view.getUint16(at, true) : book[at]);
        at += flags & 1 ? 2 : 1;
      }
      skip(rich * 4 + extra);
      return text;
    };
  };

  const custom = new Map<number, string>();
  const formats: number[] = [];
  const names: { name: string; at: number }[] = [];
  let strings: string[] = [];
  let from1904 = false;
  for (let at = 0; at + 4 <= book.length; ) {
    const { kind, from, to } = record(at);
    at = to;
    if (kind === 0x0a) break;
    if (kind === 0x2f) throw new Error("The workbook has a password");
    if (kind === 0x22) from1904 = book[from] === 1;
    if (kind === 0x41e) custom.set(view.getUint16(from, true), reader([{ from: from + 2, to }])());
    if (kind === 0xe0) formats.push(view.getUint16(from + 2, true));
    // Sheets only: charts and macros of their own have another type, hidden ones say so.
    if (kind === 0x85 && book[from + 5] === 0 && !(book[from + 4] & 3))
      names.push({ at: view.getUint32(from, true), name: reader([{ from: from + 7, to }])(book[from + 6]) });
    if (kind === 0xfc) {
      const parts = [{ from: from + 8, to }];
      while (at + 4 <= book.length && record(at).kind === 0x3c) {
        parts.push(record(at));
        at = record(at).to;
      }
      const next = reader(parts);
      const total = Math.min(view.getUint32(from + 4, true), book.length);
      strings = Array.from({ length: total }, () => next());
    }
  }
  const number = (value: number, style: number) => shownNumber(value, formatOf(formats[style] ?? 0, custom), from1904);
  const packed = (value: number) => {
    let is: number;
    if (value & 2) is = value >> 2;
    else {
      const room = new DataView(new ArrayBuffer(8));
      room.setUint32(4, value & 0xfffffffc, true);
      is = room.getFloat64(0, true);
    }
    return value & 1 ? is / 100 : is;
  };
  const sheet = (at: number) => {
    const rows: string[][] = [];
    let last = 0;
    let formula: [number, number] | undefined;
    let depth = 0;
    const put = (row: number, column: number, text: string) => {
      last = Math.max(last, row + 1);
      // An .xls sheet is 256 columns wide.
      if (row < MAX_ROWS && column < 256) (rows[row] ??= [])[column] = text;
    };
    while (at + 4 <= book.length) {
      const { kind, from, to } = record(at);
      at = to;
      // A chart inside the sheet opens and closes its own.
      if (kind === 0x809) depth++;
      if (kind === 0x0a && --depth <= 0) break;
      if (depth > 1 || (to - from < 6 && kind !== 0x207)) continue;
      if (kind === 0x207) {
        if (formula) put(...formula, reader([{ from, to }])());
        formula = undefined;
        continue;
      }
      const [row, column, style] = [view.getUint16(from, true), view.getUint16(from + 2, true), view.getUint16(from + 4, true)];
      if (kind === 0xfd) put(row, column, strings[view.getUint32(from + 6, true)] ?? "");
      else if (kind === 0x204) put(row, column, reader([{ from: from + 6, to }])());
      else if (kind === 0x203) put(row, column, number(view.getFloat64(from + 6, true), style));
      else if (kind === 0x27e) put(row, column, number(packed(view.getInt32(from + 6, true)), style));
      else if (kind === 0xbd)
        for (let cell = from + 4, at = column; cell + 6 <= to - 2; cell += 6, at++)
          put(row, at, number(packed(view.getInt32(cell + 2, true)), view.getUint16(cell, true)));
      else if (kind === 0x205) put(row, column, book[from + 7] ? "#ERROR" : book[from + 6] ? "TRUE" : "FALSE");
      else if (kind === 0x06) {
        // The last result, which is a number unless its last two bytes are ff.
        if (view.getUint16(from + 12, true) !== 0xffff) put(row, column, number(view.getFloat64(from + 6, true), style));
        else if (book[from + 6] === 0) formula = [row, column];
        else if (book[from + 6] === 1) put(row, column, book[from + 8] ? "TRUE" : "FALSE");
        else if (book[from + 6] === 2) put(row, column, "#ERROR");
      }
    }
    return {
      rows: Array.from({ length: Math.min(last, MAX_ROWS) }, (_, row) => Array.from(rows[row] ?? [], (cell) => cell ?? "")),
      cut: last > MAX_ROWS,
    };
  };
  // Any number of names may share one sheet.
  const read = new Map<number, ReturnType<typeof sheet>>();
  return names.map(({ name, at }) => {
    if (!read.has(at)) read.set(at, sheet(at));
    return { name, ...read.get(at)! };
  });
}

/** The words of each slide, its title first. */
export async function readOldSlides(data: ArrayBuffer): Promise<Block[][]> {
  const stream = compound(new Uint8Array(data));
  const deck = stream("PowerPoint Document");
  const user = stream("Current User");
  if (!deck || !user) throw new Error("Not a PowerPoint 97 file");
  const view = new DataView(deck.buffer);
  type Atom = { kind: number; at: number; from: number; to: number; index: number; whole: boolean };
  const atoms = function* (from: number, to: number): Generator<Atom> {
    for (let at = from; at + 8 <= to; ) {
      const head = view.getUint16(at, true);
      const end = Math.min(to, at + 8 + view.getUint32(at + 4, true));
      yield { kind: view.getUint16(at + 2, true), at, from: at + 8, to: end, index: head >> 4, whole: (head & 15) === 15 };
      at = end;
    }
  };
  const inside = function* (from: number, to: number): Generator<Atom> {
    for (const atom of atoms(from, to)) {
      yield atom;
      if (atom.whole) yield* inside(atom.from, atom.to);
    }
  };
  // Every save adds a list of where parts now lie; the newest is read first and wins.
  const where = new Map<number, number>();
  const seen = new Set<number>();
  let document = 0;
  for (let edit = new DataView(user.buffer).getUint32(16, true); edit && !seen.has(edit) && edit + 28 <= deck.length; ) {
    seen.add(edit);
    document ||= view.getUint32(edit + 8 + 16, true);
    const list = view.getUint32(edit + 8 + 12, true);
    const end = list + 8 + view.getUint32(list + 4, true);
    for (let at = list + 8; at + 4 <= end; ) {
      const head = view.getUint32(at, true);
      at += 4;
      for (let index = 0; index < head >>> 20 && at + 4 <= end; index++, at += 4) {
        const id = (head & 0xfffff) + index;
        if (!where.has(id)) where.set(id, view.getUint32(at, true));
      }
    }
    edit = view.getUint32(edit + 8 + 8, true);
  }
  // Parts lie apart, so that all of them together are no longer than the deck.
  let room = deck.length;
  const part = (id: number) => {
    const at = where.get(id);
    if (at === undefined) return [];
    const end = Math.min(deck.length, at + 8 + view.getUint32(at + 4, true));
    if ((room -= end - at) < 0) throw new Error("Not a PowerPoint 97 file");
    return [...inside(at, end)];
  };
  const wide = new TextDecoder("utf-16le");
  const latin = new TextDecoder("latin1");
  const say = (atom: Atom) =>
    atom.kind === 0xfa0
      ? wide.decode(deck.subarray(atom.from, atom.to))
      : atom.kind === 0xfa8
        ? latin.decode(deck.subarray(atom.from, atom.to))
        : undefined;
  const slides: Block[][] = [];
  // List 0 is the slides; masters and notes have their own.
  const list = part(document).find((atom) => atom.kind === 0xff0 && atom.index === 0);
  let title = false;
  const add = (text: string) => {
    const lines = text.split("\r").map((line) => line.replaceAll("\v", "\n")).filter((line) => line.trim());
    slides.at(-1)!.push(
      ...lines.map((line): Block => ({ tag: title ? "h2" : "p", runs: [{ text: line }] })),
    );
  };
  const finish = (id: number) => {
    // Text boxes keep their own words, where the outline above has none of them.
    title = false;
    for (const atom of part(id)) {
      if (atom.kind === 0xf9f) title = [0, 6].includes(view.getUint32(atom.from, true));
      const text = say(atom);
      if (text) add(text);
    }
  };
  let last: number | undefined;
  for (const atom of list ? atoms(list.from, list.to) : []) {
    if (atom.kind === 0x3f3) {
      if (last !== undefined) finish(last);
      slides.push([]);
      last = view.getUint32(atom.from, true);
    } else if (atom.kind === 0xf9f) title = [0, 6].includes(view.getUint32(atom.from, true));
    else if (slides.length) add(say(atom) ?? "");
  }
  if (last !== undefined) finish(last);
  if (!slides.length) throw new Error("No slides");
  return slides;
}

const PAGES: Record<number, string> = { 932: "shift_jis", 936: "gb18030", 949: "euc-kr", 950: "big5", 874: "windows-874", 65001: "utf-8" };
const CHARSETS: Record<number, number> = { 128: 932, 129: 949, 134: 936, 136: 950, 161: 1253, 162: 1254, 163: 1258, 177: 1255, 178: 1256, 186: 1257, 204: 1251, 222: 874, 238: 1250 };
/** Groups that hold the file's own tables, not its text. */
const ASIDE = new Set("stylesheet info colortbl header headerl headerr headerf footer footerl footerr footerf footnote annotation nonshppict bkmkstart bkmkend xe tc object".split(" "));

export function readRtf(data: ArrayBuffer): Block[] {
  const bytes = new Uint8Array(data);
  let source = "";
  for (let at = 0; at < bytes.length; at += 8192) source += String.fromCharCode(...bytes.subarray(at, at + 8192));
  type State = Look & { to: "text" | "skip" | "fonts" | "picture" | "link"; font: number; after: number; href?: string };
  let state: State = { to: "text", font: 0, after: 1 };
  const saved: State[] = [];
  const fonts = new Map<number, number>();
  let page = 1252;
  let waiting: number[] = [];
  let drop = 0;
  let link = "";
  let hex = "";
  let kind = "";
  let runs: Run[] = [];
  let align: "center" | "right" | undefined;
  let outline = 9;
  let inTable = false;
  let rows: Cell[][] = [];
  let cells: string[] = [];
  let cell: string[] = [];
  const blocks: Block[] = [];
  const say = (text: string) => {
    if (state.to === "link") link += text;
    if (state.to !== "text" || state.hidden || state.deleted) return;
    const { bold, italic, underline, strike, size = 12, href } = state;
    addRun(runs, { text, bold, italic, underline, strike, size, href });
  };
  // A letter of Chinese or Japanese is two bytes, one of which may stand in the file as plain text.
  const flush = () => {
    if (!waiting.length) return;
    const code = fonts.get(state.font) ?? page;
    const letters = Uint8Array.from(waiting);
    waiting = [];
    let decoder: TextDecoder;
    try {
      decoder = new TextDecoder(PAGES[code] ?? `windows-${code}`);
    } catch {
      decoder = new TextDecoder("windows-1252");
    }
    say(decoder.decode(letters));
  };
  const byte = (value: number) => {
    if (drop > 0) drop--;
    else waiting.push(value);
  };
  const line = () => {
    const said = runs.map((run) => run.text).join("");
    if (inTable) cell.push(said);
    else {
      if (rows.length) blocks.push({ tag: "table", rows });
      rows = [];
      if (said.trim()) blocks.push({ tag: outline < 9 ? (`h${Math.min(3, outline + 1)}` as "h1") : "p", runs, ...(align && { align }) });
    }
    runs = [];
  };
  const token = /\\([a-z]+)(-?\d+)? ?|\\'([\da-f]{2})|\\([^a-z])|([{}])|[\r\n]+|([^\\{}\r\n]+)/gi;
  for (const [, word, digits, code, sign, brace, plain] of source.matchAll(token)) {
    if (plain !== undefined) {
      if (state.to === "picture") hex += plain.replace(/[^\da-f]/gi, "");
      else for (let at = 0; at < plain.length; at++) byte(plain.charCodeAt(at));
      continue;
    }
    if (code !== undefined) {
      byte(parseInt(code, 16));
      continue;
    }
    if (word === undefined && brace === undefined && sign === undefined) continue;
    flush();
    if (brace === "{") {
      saved.push({ ...state });
      drop = 0;
    } else if (brace === "}") {
      const was = state;
      state = saved.pop() ?? state;
      drop = 0;
      if (was.to === "picture" && state.to !== "picture") {
        const type = { pngblip: "image/png", jpegblip: "image/jpeg" }[kind];
        const picture = Uint8Array.from(hex.match(/../g) ?? [], (pair) => parseInt(pair, 16));
        if (type && picture.length && !was.deleted) blocks.push({ tag: "img", src: URL.createObjectURL(new Blob([picture], { type })) });
        hex = kind = "";
      }
      if (was.to === "link" && state.to !== "link") {
        state.href = safeLink(/HYPERLINK\s+"([^"]+)"/.exec(link)?.[1]);
        link = "";
      }
    } else if (sign !== undefined) {
      if (sign === "*") {
        // An aside for those who know it. The words that follow bring back the two known here.
        state.to = "skip";
      } else if (sign === "~") say("\u00a0");
      else if (sign === "_") say("-");
      else if ("\\{}".includes(sign)) byte(sign.charCodeAt(0));
      else if (sign === "\n" || sign === "\r") line();
    } else if (word !== undefined) {
      const value = digits === undefined ? undefined : Number(digits);
      const onOff = value !== 0;
      const look = word === "ul" ? "underline" : { b: "bold", i: "italic", strike: "strike", v: "hidden", deleted: "deleted" }[word];
      if (word === "fldinst") state.to = "link";
      else if (word === "shppict") state.to = "text";
      else if (word === "fonttbl") state.to = "fonts";
      else if (word === "pict" && state.to !== "skip") state.to = "picture";
      else if (word === "pngblip" || word === "jpegblip") kind = word;
      else if (ASIDE.has(word)) state.to = "skip";
      else if (word === "ansicpg") page = value ?? page;
      else if (word === "uc") state.after = value ?? 1;
      else if (word === "u" && value !== undefined) {
        say(String.fromCharCode(value & 0xffff));
        drop = state.after;
      } else if (word === "f") state.font = value ?? 0;
      else if (word === "fcharset" && state.to === "fonts") {
        if (CHARSETS[value ?? 0]) fonts.set(state.font, CHARSETS[value ?? 0]);
      } else if (look) state = { ...state, [look]: onOff };
      else if (word === "ulnone") state.underline = false;
      else if (word === "fs") state.size = (value ?? 24) / 2;
      else if (word === "plain") state = { ...state, bold: false, italic: false, underline: false, strike: false, hidden: false, deleted: false, size: 12 };
      else if (state.to !== "text") continue;
      else if (word === "par" || word === "sect") line();
      else if (word === "line") say("\n");
      else if (word === "tab") say("\t");
      else if (word === "pard") {
        align = undefined;
        outline = 9;
        inTable = false;
      } else if (word === "intbl") inTable = true;
      else if (word === "outlinelevel") outline = value ?? 9;
      else if (word === "qc") align = "center";
      else if (word === "qr") align = "right";
      else if (word === "cell") {
        inTable = true;
        line();
        cells.push(cell.join("\n"));
        cell = [];
      } else if (word === "row") {
        rows.push(cells);
        cells = [];
        inTable = false;
      } else {
        const mark = { emdash: "—", endash: "–", lquote: "‘", rquote: "’", ldblquote: "“", rdblquote: "”", bullet: "•", emspace: "\u2003", enspace: "\u2002" }[word];
        if (mark) say(mark);
      }
    }
  }
  flush();
  line();
  if (rows.length) blocks.push({ tag: "table", rows });
  return relative(blocks);
}
