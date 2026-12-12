import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { deflateRawSync } from "node:zlib";
import { createRequire } from "node:module";
import { test } from "node:test";
import {
  readDelimited,
  readSheets,
  readSlides,
  readText,
  readWord,
} from "./officeRead.ts";

// jsdom is installed with the website's packages.
const webPkg = existsSync(new URL("../web/package.json", import.meta.url))
  ? new URL("../web/package.json", import.meta.url)
  : new URL("../../web/package.json", import.meta.url);
const { JSDOM } = createRequire(webPkg)("jsdom");
globalThis.DOMParser = new JSDOM("").window.DOMParser;
URL.createObjectURL ??= () => "blob:x";

function zip(files) {
  const locals = [];
  const central = [];
  let at = 0;
  for (const [name, content] of Object.entries(files)) {
    const title = Buffer.from(name);
    const raw = Buffer.from(content);
    const packed = deflateRawSync(raw);
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(8, 8);
    local.writeUInt32LE(packed.length, 18);
    local.writeUInt32LE(raw.length, 22);
    local.writeUInt16LE(title.length, 26);
    const head = Buffer.alloc(46);
    head.writeUInt32LE(0x02014b50, 0);
    head.writeUInt16LE(8, 10);
    head.writeUInt32LE(packed.length, 20);
    head.writeUInt32LE(raw.length, 24);
    head.writeUInt16LE(title.length, 28);
    head.writeUInt32LE(at, 42);
    locals.push(local, title, packed);
    central.push(head, title);
    at += local.length + title.length + packed.length;
  }
  const directory = Buffer.concat(central);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(Object.keys(files).length, 10);
  end.writeUInt32LE(directory.length, 12);
  end.writeUInt32LE(at, 16);
  const whole = Buffer.concat([...locals, directory, end]);
  return whole.buffer.slice(whole.byteOffset, whole.byteOffset + whole.length);
}
const NS = 'xmlns:w="w" xmlns:r="r" xmlns:a="a" xmlns:p="p" xmlns:x="x"';
const rels = (items) =>
  `<Relationships>${Object.entries(items)
    .map(([id, target]) => `<Relationship Id="${id}" Target="${target}"/>`)
    .join("")}</Relationships>`;

test("a Word file gives its headings, lists, tables and links", async () => {
  const blocks = await readWord(
    zip({
      "word/document.xml": `<w:document ${NS}><w:body>
        <w:p><w:pPr><w:pStyle w:val="1"/></w:pPr><w:r><w:t>计划</w:t></w:r></w:p>
        <w:p><w:r><w:rPr><w:b/></w:rPr><w:t>粗</w:t></w:r><w:r><w:t>细</w:t></w:r></w:p>
        <w:p><w:pPr><w:numPr/></w:pPr><w:r><w:t>一</w:t></w:r></w:p>
        <w:p><w:pPr><w:numPr/></w:pPr><w:r><w:t>二</w:t></w:r></w:p>
        <w:p><w:hyperlink r:id="r1"><w:r><w:t>官网</w:t></w:r></w:hyperlink></w:p>
        <w:p><w:hyperlink r:id="r2"><w:r><w:t>坏</w:t></w:r></w:hyperlink></w:p>
        <w:tbl><w:tr><w:tc><w:p><w:r><w:t>甲</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>乙</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
      </w:body></w:document>`,
      "word/_rels/document.xml.rels": rels({
        r1: "https://example.com",
        r2: "javascript:alert(1)",
      }),
      // A Chinese Word's style ids are numbers; only the name says it is a heading.
      "word/styles.xml": `<w:styles ${NS}><w:style w:styleId="1"><w:name w:val="heading 1"/></w:style></w:styles>`,
    }),
  );
  assert.deepEqual(
    blocks.map((block) => block.tag),
    ["h1", "p", "ul", "p", "p", "table"],
  );
  assert.equal(blocks[1].runs[0].bold, true);
  assert.equal(blocks[2].items.length, 2);
  assert.equal(blocks[3].runs[0].href, "https://example.com");
  assert.equal(blocks[4].runs[0].href, undefined);
  assert.deepEqual(blocks[5].rows, [["甲", "乙"]]);
});

test("a workbook keeps its sheets, gaps, shared text and dates", async () => {
  const sheets = await readSheets(
    zip({
      "xl/workbook.xml": `<workbook ${NS}><sheets>
        <sheet name="一月" r:id="r1"/><sheet name="藏" state="hidden" r:id="r2"/>
      </sheets></workbook>`,
      "xl/_rels/workbook.xml.rels": rels({
        r1: "worksheets/sheet1.xml",
        r2: "worksheets/sheet2.xml",
      }),
      "xl/sharedStrings.xml": "<sst><si><t>名字</t></si></sst>",
      "xl/styles.xml": `<styleSheet><numFmts><numFmt numFmtId="170" formatCode="yyyy&quot;年&quot;m&quot;月&quot;"/></numFmts>
        <cellXfs><xf numFmtId="0"/><xf numFmtId="14"/><xf numFmtId="170"/></cellXfs></styleSheet>`,
      "xl/worksheets/sheet1.xml": `<worksheet><sheetData>
        <row><c r="A1" t="s"><v>0</v></c><c r="C1"><v>3.5</v></c></row>
        <row><c r="A2" s="1"><v>45992</v></c><c r="B2" s="2"><v>45992.5</v></c></row>
      </sheetData></worksheet>`,
      "xl/worksheets/sheet2.xml": "<worksheet/>",
    }),
  );
  assert.equal(sheets.length, 1);
  assert.equal(sheets[0].name, "一月");
  assert.deepEqual(sheets[0].rows, [
    ["名字", "", "3.5"],
    ["2025-12-01", "2025-12-01 12:00"],
  ]);
});

test("slides come in deck order, without what every slide repeats", async () => {
  const slide = (title, ...lines) => `<p:sld ${NS}><p:cSld><p:spTree>
    <p:sp><p:nvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>${title}</a:t></a:r></a:p></p:txBody></p:sp>
    <p:sp><p:nvSpPr><p:nvPr><p:ph type="sldNum"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>7</a:t></a:r></a:p></p:txBody></p:sp>
    <p:sp><p:txBody>${lines.map((line) => `<a:p><a:r><a:t>${line}</a:t></a:r></a:p>`).join("")}</p:txBody></p:sp>
  </p:spTree></p:cSld></p:sld>`;
  const slides = await readSlides(
    zip({
      "ppt/presentation.xml": `<p:presentation ${NS}><p:sldIdLst><p:sldId id="256" r:id="r2"/><p:sldId id="257" r:id="r1"/></p:sldIdLst></p:presentation>`,
      "ppt/_rels/presentation.xml.rels": rels({
        r1: "slides/slide1.xml",
        r2: "slides/slide2.xml",
      }),
      "ppt/slides/slide1.xml": slide("后", "只有一行"),
      "ppt/slides/slide2.xml": slide("先", "甲", "乙"),
    }),
  );
  assert.deepEqual(
    slides.map((blocks) => blocks.map((block) => block.tag)),
    [
      ["h2", "ul"],
      ["h2", "p"],
    ],
  );
  assert.equal(slides[0][0].runs[0].text, "先");
});

test("a CSV survives quotes, line ends and Excel's Chinese encoding", () => {
  assert.deepEqual(readDelimited('a,"b,""c""\nd"\r\n1,2', ",")[0].rows, [
    ["a", 'b,"c"\nd'],
    ["1", "2"],
  ]);
  const gbk = new Uint8Array([0xd6, 0xd0, 0xce, 0xc4]);
  assert.equal(readText(gbk.buffer), "中文");
});

test("text in the encodings Excel saves outside China reads as written", () => {
  const bytes = (hex) => Uint8Array.from(hex.match(/../g), (pair) => parseInt(pair, 16)).buffer;
  // Shift_JIS, as Excel in Japan saves a CSV.
  assert.equal(
    readText(bytes("82b290bf8b818f912c8be08a7a0d0a8365835883672c313030")),
    "ご請求書,金額\r\nテスト,100",
  );
  // UTF-16 with its byte-order mark, as Excel's "Unicode text" and Notepad save.
  assert.equal(readText(bytes("fffe0d544d5209002450")), "名前\t値");
  assert.equal(readText(bytes("feff540d524d00095024")), "名前\t値");
  // Big5, as Excel in Taiwan saves.
  assert.equal(readText(bytes("b56fb2bcaaf7c342a658ad70")), "發票金額合計");
  // EUC-KR cannot be told from Chinese by its bytes; the system's language says.
  assert.equal(readText(bytes("c3bbb1b8bcad20b1ddbed7"), "ko-KR"), "청구서 금액");
  // A Chinese file still reads as Chinese, whatever else its bytes could spell.
  const chinese = bytes("b7a2c6b1bdf0b6eebacfbcc6a3acc7ebb2e9cad5a1a3");
  assert.equal(readText(chinese), "发票金额合计，请查收。");
  assert.equal(readText(chinese, "ja-JP"), "发票金额合计，请查收。");
  // So does a traditional name saved as GBK, though Shift_JIS spells kana with its bytes.
  assert.equal(readText(bytes("82a582dc")), "偉傑");
});

test("furigana stays out of the text it annotates", async () => {
  // Excel in Japan stores how each typed word was read (rPh) beside the cell's text.
  const sheets = await readSheets(
    zip({
      "xl/workbook.xml": `<workbook ${NS}><sheets><sheet name="s" r:id="r1"/></sheets></workbook>`,
      "xl/_rels/workbook.xml.rels": rels({ r1: "worksheets/sheet1.xml" }),
      "xl/sharedStrings.xml": `<sst><si><t>請求書</t><rPh sb="0" eb="3"><t>セイキュウショ</t></rPh><phoneticPr fontId="1"/></si>
        <si><r><t>合</t></r><r><t>計</t></r><rPh sb="0" eb="2"><t>ゴウケイ</t></rPh></si></sst>`,
      "xl/worksheets/sheet1.xml": `<worksheet><sheetData><row>
        <c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c>
        <c r="C1" t="inlineStr"><is><t>金額</t><rPh sb="0" eb="2"><t>キンガク</t></rPh></is></c>
      </row></sheetData></worksheet>`,
    }),
  );
  assert.deepEqual(sheets[0].rows, [["請求書", "合計", "金額"]]);
  // Word keeps the reading (rt) and the word it sits over (rubyBase) inside one run.
  const ruby = `<w:r><w:ruby><w:rt><w:r><w:t>とうきょう</w:t></w:r></w:rt><w:rubyBase><w:r><w:t>東京</w:t></w:r></w:rubyBase></w:ruby></w:r>`;
  const blocks = await readWord(
    zip({
      "word/document.xml": `<w:document ${NS}><w:body>
        <w:p>${ruby}<w:r><w:t>都</w:t></w:r></w:p>
        <w:tbl><w:tr><w:tc><w:p>${ruby}</w:p></w:tc></w:tr></w:tbl>
      </w:body></w:document>`,
    }),
  );
  assert.equal(blocks[0].runs.map((run) => run.text).join(""), "東京都");
  assert.deepEqual(blocks[1].rows, [["東京"]]);
});

test("files saved by a real office suite (LibreOffice 26.2) read back whole", async () => {
  const file = (name) => {
    const bytes = readFileSync(new URL(`../client-rune/tests/office/${name}`, import.meta.url));
    return bytes.buffer.slice(
      bytes.byteOffset,
      bytes.byteOffset + bytes.length,
    );
  };
  const text = (runs) => runs.map((run) => run.text).join("");
  const word = await readWord(file("libreoffice.docx"));
  assert.deepEqual(
    word.map((block) => block.tag),
    ["h1", "p", "table", "ul"],
  );
  assert.equal(text(word[0].runs), "标题 Title");
  assert.ok(word[1].runs.some((run) => run.bold && run.text === "粗体"));
  assert.deepEqual(word[2].rows, [
    ["A1", "B1"],
    ["A2", "B2"],
  ]);
  assert.deepEqual(word[3].items.map(text), ["一", "二"]);
  const [sheet] = await readSheets(file("libreoffice.xlsx"));
  assert.deepEqual(sheet.rows, [
    ["名前", "数量"],
    ["りんご", "3"],
    ["みかん", "5"],
  ]);
  const slides = await readSlides(file("libreoffice.pptx"));
  assert.deepEqual(
    slides.map((blocks) => blocks.map((block) => text(block.runs)).join("")),
    ["スライド一 Slide one", "Second slide"],
  );
});
