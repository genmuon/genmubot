/*
 * Reads a PowerPoint file as slides to draw: where each box sits, its fill, its words and their
 * size, taken from the slide, its layout and its master in that order.
 * Known limit: effects, animations and most outlines other than rectangles and ellipses are left
 * out, and a chart comes as the table of its numbers.
 */
import { all, attr, kid, kids, linkId, beside, links, picture, plain, safeLink, Zip } from "./officeRead.ts";
import type { Links, Run } from "./officeRead.ts";

/** `size` in points of the slide. */
export type SlideRun = Run & { color?: string };
export type Line = {
  runs: SlideRun[];
  size: number;
  align?: string;
  bullet?: string;
  /** Points from the box's left edge, to the words and to the mark before them. */
  indent: number;
  mark: number;
};
/** Where it sits, as shares of the slide. */
export type Shape = {
  x: number;
  y: number;
  w: number;
  h: number;
  turn: number;
  flip?: boolean;
  fill?: string;
  edge?: { color: string; width: number };
  corner?: "round" | "ellipse";
  image?: string;
  stroke?: "down" | "up";
  title?: boolean;
  anchor?: string;
  inset?: number[];
  lines?: Line[];
  rows?: string[][];
  /** Points, where a cell says its own. */
  sizes?: (number | undefined)[][];
  /** Whether the file has more rows than these. */
  cut?: boolean;
  /** Words the file gives no place for. */
  loose?: boolean;
};
/** In points. */
export type Slide = { width: number; height: number; fill: string; shapes: Shape[] };

const EMU = 12700;
type Box = [number, number, number, number];
type Layer = { doc: Document; rels: Links };

export async function readSlides(data: ArrayBuffer): Promise<Slide[]> {
  const zip = new Zip(new Uint8Array(data));
  const part = "ppt/presentation.xml";
  const [deck, rels] = await Promise.all([zip.xml(part), links(zip, part)]);
  if (!deck) throw new Error("Not a presentation");
  const size = all(deck, "sldSz")[0];
  const width = Number(attr(size, "cx") ?? 12192000);
  const height = Number(attr(size, "cy") ?? 6858000);
  const layers = new Map<string, Promise<Layer | null>>();
  const layer = (name?: string) => {
    if (!name) return Promise.resolve(null);
    if (!layers.has(name))
      layers.set(
        name,
        Promise.all([zip.xml(name), links(zip, name)]).then(([doc, own]) => doc && { doc, rels: own }),
      );
    return layers.get(name)!;
  };
  const above = (from: Layer | null, kind: string) => {
    const target = [...(from?.rels.found.values() ?? [])].find((to) => to.includes(`${kind}/`));
    return layer(target && beside(from!.rels.part, target));
  };
  const themes = new Map<Layer, Map<string, string>>();
  const palette = async (master: Layer | null) => {
    if (!master) return new Map<string, string>();
    if (!themes.has(master)) {
      const theme = await above(master, "theme");
      const colors = new Map<string, string>();
      for (const slot of Array.from((theme && all(theme.doc, "clrScheme")[0]?.children) ?? [])) {
        const is = slot.firstElementChild ?? undefined;
        colors.set(slot.localName, attr(is, "lastClr") ?? attr(is, "val") ?? "000000");
      }
      // `tx1` and `bg1` are what the master says they are, usually dk1 and lt1.
      for (const name of Array.from(all(master.doc, "clrMap")[0]?.attributes ?? []))
        colors.set(name.localName, colors.get(name.value) ?? "000000");
      themes.set(master, colors);
    }
    return themes.get(master)!;
  };

  const slides: Slide[] = [];
  for (const entry of all(deck, "sldId")) {
    const target = rels.found.get(linkId(entry) ?? "");
    const slide = await layer(target && beside(part, target));
    if (!slide) continue;
    const layout = await above(slide, "slideLayouts");
    const master = await above(layout, "slideMasters");
    const colors = await palette(master);
    const stack = [slide, layout, master].filter((one): one is Layer => !!one);
    const shapes: Shape[] = [];
    // What a layout and its master draw themselves sits under the slide; their placeholders only
    // say where the slide's go.
    const plainOf = (one: Layer | null) => !!one && attr(one.doc.documentElement, "showMasterSp") !== "0";
    const under = [plainOf(slide) && plainOf(layout) && master, plainOf(slide) && layout, slide];
    for (const one of under) {
      const tree = one && all(one.doc, "spTree")[0];
      if (one && tree) await draw(tree, one, one !== slide, (box) => box);
    }
    async function draw(tree: Element, from: Layer, background: boolean, place: (box: Box) => Box) {
      for (const node of Array.from(tree.children)) {
        const name = node.localName;
        const holder = all(node, "ph")[0];
        const kind = attr(holder, "type") ?? "body";
        if (name === "AlternateContent") {
          const [plainer, choice] = [kid(node, "Fallback"), kid(node, "Choice")];
          const drawable = plainer?.children.length ? plainer : choice;
          if (drawable) await draw(drawable, from, background, place);
        } else if (name === "grpSp") {
          const frame = kid(kid(node, "grpSpPr"), "xfrm");
          const [outer, inner] = [boxOf(frame, "off", "ext"), boxOf(frame, "chOff", "chExt")];
          await draw(node, from, background, (box) =>
            place(
              outer && inner && inner[2] && inner[3]
                ? [
                    outer[0] + ((box[0] - inner[0]) * outer[2]) / inner[2],
                    outer[1] + ((box[1] - inner[1]) * outer[3]) / inner[3],
                    (box[2] * outer[2]) / inner[2],
                    (box[3] * outer[3]) / inner[3],
                  ]
                : box,
            ),
          );
        } else if (["sp", "pic", "cxnSp", "graphicFrame"].includes(name)) {
          // The date, slide number and footer every slide repeats.
          if (holder && (background || ["dt", "sldNum", "ftr"].includes(kind))) continue;
          await shape(node, from, holder, kind, place);
        }
      }
    }
    async function shape(node: Element, from: Layer, holder: Element | undefined, kind: string, place: (box: Box) => Box) {
      const title = kind === "title" || kind === "ctrTitle";
      // The same placeholder on the layout, by number, and on the master, by what it is for.
      const same = holder
        ? [layout, master].flatMap((one) => {
            const found = one ? all(one.doc, "ph") : [];
            const index = attr(holder, "idx");
            const type = (ph: Element) => (attr(ph, "type") ?? "body").replace("ctrTitle", "title").replace("subTitle", "body").replace("obj", "body");
            const match =
              (one === layout && index && found.find((ph) => attr(ph, "idx") === index)) ||
              found.find((ph) => type(ph) === type(holder));
            return match ? [match.closest("sp, pic, graphicFrame")!] : [];
          })
        : [];
      const chain = [node, ...same];
      const props = chain.map((one) => kid(one, "spPr"));
      const frame = [kid(node, "xfrm"), ...props.map((one) => one && kid(one, "xfrm"))].find(Boolean);
      const own = boxOf(frame, "off", "ext");
      if (!own && !(holder && node.localName === "sp")) return;
      // Without a place anywhere: a title at the top, other words below it, shared out further down.
      const [x, y, w, h] = own ? place(own) : [width * 0.05, height * 0.05, width * 0.9, height * 0.15];
      const at: Shape = {
        x: x / width,
        y: y / height,
        w: w / width,
        h: h / height,
        turn: Number(attr(frame, "rot") ?? 0) / 60000,
        ...(attr(frame, "flipH") === "1" && { flip: true }),
      };
      if (node.localName === "graphicFrame") {
        const table = all(node, "tbl")[0];
        const chart = all(node, "chart")[0];
        const art = all(node, "relIds")[0];
        if (table) {
          const cells = kids(table, "tr").map((row) => kids(row, "tc"));
          at.rows = cells.map((row) => row.map((cell) => all(cell, "p").map(plain).join("\n")));
          at.sizes = cells.map((row) =>
            row.map((cell) => Number(all(cell, "rPr").map((run) => attr(run, "sz")).find(Boolean)) / 100 || undefined),
          );
        } else if (chart) {
          const file = await layer(beside(from.rels.part, from.rels.found.get(linkId(chart) ?? "") ?? ""));
          if (file) Object.assign(at, chartRows(file.doc));
        } else if (art) {
          // SmartArt keeps what it last drew beside its data, under the same number.
          const number = /(\d+)\.xml$/.exec(from.rels.found.get(attr(art, "dm") ?? "") ?? "")?.[1];
          const drawing = await layer(number && beside(from.rels.part, `../diagrams/drawing${number}.xml`));
          const tree = drawing && all(drawing.doc, "spTree")[0];
          if (tree) await draw(tree, drawing, false, (box) => place([box[0] + own![0], box[1] + own![1], box[2], box[3]]));
          return;
        }
        if (at.rows?.length) shapes.push(at);
        return;
      }
      if (node.localName === "pic") {
        const image = await picture(zip, from.rels, attr(all(node, "blip")[0], "embed"));
        if (image) shapes.push({ ...at, image: image.src, ...outline(props) });
        return;
      }
      const geometry = attr(props.map((one) => one && kid(one, "prstGeom")).find(Boolean), "prst") ?? "rect";
      Object.assign(at, outline(props, kid(kid(node, "style"), "lnRef")));
      if (node.localName === "cxnSp" || /^(line|straightConnector)/.test(geometry)) {
        if (at.edge) shapes.push({ ...at, stroke: (attr(frame, "flipV") === "1") !== !!at.flip ? "up" : "down", flip: false });
        return;
      }
      if (geometry === "ellipse") at.corner = "ellipse";
      else if (/^round|flowChartTerminator/.test(geometry)) at.corner = "round";
      const fill = props.flatMap((one) => (one ? fillOf(one) : []))[0];
      at.fill = fill?.css;
      if (fill?.image) at.image = (await picture(zip, from.rels, fill.image))?.src;
      if (!fill) {
        const themed = kid(kid(node, "style"), "fillRef");
        if (themed && attr(themed, "idx") !== "0") at.fill = colorOf(themed);
      }
      const body = kid(node, "txBody");
      if (body && plain(body).trim()) {
        const bodies = chain.map((one) => kid(kid(one, "txBody"), "bodyPr"));
        const bodyAttr = (name: string) => bodies.map((one) => attr(one, name)).find((value) => value !== undefined);
        at.title = title;
        if (!own) at.loose = true;
        // Words that scroll start at the top, or their first lines could not be reached.
        at.anchor = own && bodyAttr("anchor");
        at.inset = [["tIns", 45720], ["rIns", 91440], ["bIns", 45720], ["lIns", 91440]].map(
          ([name, usual]) => Number(bodyAttr(name as string) ?? usual) / EMU,
        );
        const shrink = Number(attr(all(body, "normAutofit")[0], "fontScale") ?? 100000) / 100000;
        const text = master && all(master.doc, title ? "titleStyle" : holder ? "bodyStyle" : "otherStyle")[0];
        const defaults = [...chain.map((one) => kid(kid(one, "txBody"), "lstStyle")), text ?? undefined, all(deck!, "defaultTextStyle")[0]];
        const themed = kid(kid(node, "style"), "fontRef");
        at.lines = lines(body, defaults, shrink, (themed && colorOf(themed)) || css(colors.get("tx1") ?? "000000"), from);
      }
      if (at.lines || (own && (at.fill || at.image || at.edge))) shapes.push(at);
    }
    function lines(body: Element, defaults: (Element | undefined)[], shrink: number, ink: string, from: Layer) {
      let count = 0;
      return kids(body, "p").map((line): Line => {
        const props = kid(line, "pPr");
        const level = Number(attr(props, "lvl") ?? 0) + 1;
        const levels = [props, ...defaults.map((style) => kid(style, `lvl${level}pPr`))];
        const first = (name: string) => levels.map((one) => attr(one, name)).find((value) => value !== undefined);
        const marks = levels.map((one) => one && kids(one, "buChar", "buAutoNum", "buNone", "buBlip")[0]).find(Boolean);
        const styles = levels.map((one) => kid(one, "defRPr"));
        const runs = kids(line, "r", "br", "fld").map((run): SlideRun => {
          if (run.localName === "br") return { text: "\n" };
          const looks = [kid(run, "rPr"), ...styles];
          const look = (name: string) => looks.map((one) => attr(one, name)).find((value) => value !== undefined);
          const color = looks.map((one) => one && kid(one, "solidFill")).find(Boolean);
          const underline = look("u");
          return {
            text: plain(run),
            bold: ["1", "true"].includes(look("b") ?? ""),
            italic: ["1", "true"].includes(look("i") ?? ""),
            underline: !!underline && underline !== "none",
            strike: /Strike$/.test(look("strike") ?? "") && look("strike") !== "noStrike",
            size: (Number(look("sz") ?? 1800) / 100) * shrink,
            color: (color && colorOf(color)) || ink,
            href: safeLink(from.rels.found.get(linkId(kid(kid(run, "rPr"), "hlinkClick")) ?? "")),
          };
        });
        const said = runs.some((run) => run.text.trim());
        const mark = said ? marks?.localName : undefined;
        if (mark === "buAutoNum") count++;
        else if (said) count = 0;
        const indent = Math.max(0, Number(first("marL") ?? 0)) / EMU;
        const empty = attr(kid(line, "endParaRPr"), "sz") ?? styles.map((one) => attr(one, "sz")).find(Boolean);
        return {
          runs,
          size: runs.reduce((most, run) => Math.max(most, run.size ?? 0), 0) || (Number(empty ?? 1800) / 100) * shrink,
          align: { ctr: "center", r: "right", just: "justify" }[first("algn") ?? ""],
          bullet: mark === "buAutoNum" ? `${count}.` : mark === "buChar" ? symbol(attr(marks, "char")) : undefined,
          indent,
          mark: Math.max(0, indent + Number(first("indent") ?? 0) / EMU),
        };
      });
    }
    function colorOf(node: Element) {
      const is = kids(node, "srgbClr", "schemeClr", "sysClr", "prstClr")[0];
      if (!is) return undefined;
      const name = attr(is, "val") ?? "";
      if (is.localName === "prstClr") return /^[a-z]+$/i.test(name) ? name.replace(/^dk/, "dark").replace(/^lt/, "light") : undefined;
      const value = is.localName === "schemeClr" ? colors.get(name) : (attr(is, "lastClr") ?? name);
      if (!value) return undefined;
      return css(value, is);
    }
    function fillOf(props: Element): { css?: string; image?: string }[] {
      const is = kids(props, "solidFill", "gradFill", "blipFill", "noFill", "pattFill")[0];
      if (!is) return [];
      if (is.localName === "noFill") return [{ css: undefined }];
      if (is.localName === "blipFill") return [{ css: undefined, image: attr(kid(is, "blip"), "embed") }];
      if (is.localName === "pattFill") return [{ css: colorOf(kid(is, "bgClr") ?? is) }];
      if (is.localName === "solidFill") return [{ css: colorOf(is) }];
      const stops = all(is, "gs").map((stop) => `${colorOf(stop)} ${Number(attr(stop, "pos")) / 1000}%`);
      const angle = Number(attr(kid(is, "lin"), "ang") ?? 5400000) / 60000 + 90;
      return [{ css: stops.length > 1 ? `linear-gradient(${angle}deg, ${stops.join(", ")})` : undefined }];
    }
    function outline(props: (Element | undefined)[], themed?: Element) {
      const line = props.map((one) => one && kid(one, "ln")).find(Boolean);
      const color = line ? kid(line, "noFill") ? undefined : kid(line, "solidFill") : undefined;
      const says = color ? colorOf(color) : !(line && kid(line, "noFill")) && themed && attr(themed, "idx") !== "0" ? colorOf(themed) : undefined;
      const wide = Number(attr(line, "w") ?? 9525) / EMU;
      return says ? { edge: { color: says, width: Math.max(0.5, wide) } } : {};
    }
    const loose = shapes.filter((shape) => shape.loose && !shape.title);
    loose.forEach((shape, at) => Object.assign(shape, { y: 0.25 + (0.7 * at) / loose.length, h: 0.7 / loose.length }));
    let fill = css(colors.get("bg1") ?? "ffffff");
    let picturePart: Shape | undefined;
    for (const one of stack) {
      const bg = all(one.doc, "bg")[0];
      if (!bg) continue;
      const props = kid(bg, "bgPr");
      const found = props ? fillOf(props)[0] : { css: colorOf(kid(bg, "bgRef") ?? bg) };
      if (found?.css) fill = found.css;
      const image = found?.image && (await picture(zip, one.rels, found.image));
      if (image) picturePart = { x: 0, y: 0, w: 1, h: 1, turn: 0, image: image.src };
      break;
    }
    slides.push({
      width: width / EMU,
      height: height / EMU,
      fill,
      shapes: picturePart ? [picturePart, ...shapes] : shapes,
    });
  }
  return slides;
}

function boxOf(frame: Element | undefined, from: string, size: string): Box | undefined {
  const [at, by] = [kid(frame, from), kid(frame, size)];
  if (!at || !by) return undefined;
  return [Number(attr(at, "x")), Number(attr(at, "y")), Number(attr(by, "cx")), Number(attr(by, "cy"))];
}
/** `RRGGBB` with the changes listed under it, near enough to how Office mixes them. */
function css(hex: string, changes?: Element) {
  let rgb = (hex.match(/[\da-f]{2}/gi) ?? ["0", "0", "0"]).slice(0, 3).map((pair) => parseInt(pair, 16));
  let alpha = 1;
  for (const change of Array.from(changes?.children ?? [])) {
    const by = Number(attr(change, "val") ?? 0) / 100000;
    const mix = { lumMod: [by, 0], shade: [by, 0], lumOff: [1, by], tint: [by, 1 - by] }[change.localName];
    if (mix) rgb = rgb.map((part) => Math.min(255, Math.max(0, part * mix[0] + 255 * mix[1])));
    if (change.localName === "alpha") alpha = by;
  }
  return `rgb(${rgb.map(Math.round).join(" ")} / ${alpha})`;
}
/** Bullets drawn with a picture font arrive as letters or private characters that mean nothing here. */
const symbol = (char = "•") => (/^[\ue000-\uf8ff§ØüqvnlwuÜ]$/.test(char) ? "•" : char);
const CHART_ROWS = 200;
function chartRows(doc: Document): Pick<Shape, "rows" | "cut"> {
  const series = all(doc, "ser");
  const points = (node: Element | undefined) =>
    node
      ? new Map(all(node, "pt").map((point) => [Number(attr(point, "idx")), kid(point, "v")?.textContent ?? ""]))
      : new Map<number, string>();
  const names = points(kid(series[0], "cat") ?? kid(series[0], "xVal"));
  const values = series.map((one) => points(kid(one, "val") ?? kid(one, "yVal")));
  const length = [names, ...values].flatMap((column) => [...column.keys()]).reduce((most, at) => Math.max(most, at + 1), 1);
  if (!series.length) return {};
  const rows = [
    ["", ...series.map((one) => [...points(kid(one, "tx")).values()][0] ?? "")],
    ...Array.from({ length: Math.min(CHART_ROWS, length) }, (_, at) => [
      names.get(at) ?? String(at + 1),
      ...values.map((column) => {
        const value = column.get(at) ?? "";
        return value && Number.isFinite(Number(value)) ? String(Number(Number(value).toPrecision(12))) : value;
      }),
    ]),
  ];
  return { rows, cut: length > CHART_ROWS };
}
