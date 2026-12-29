// npm run build:documents: writes viewer.js, viewer_enhanced.js, code_preview.js, pdf.js and pdf.cmaps.json beside this file.
import { build } from "esbuild";
import { readFileSync, readdirSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";

const here = import.meta.dirname;
const pdfjs = path.dirname(createRequire(import.meta.url).resolve("pdfjs-dist/package.json"));

// Inline both image decoders. A preview may not fetch scripts or start another worker.
const fetched = [
  "import(",
  "    /*webpackIgnore: true*/",
  "    /*@vite-ignore*/",
  '    `${WasmImage.#wasmUrl}${this._noWasmFilename}`)',
].join("\n");
const carried = `import * as jbig2Fallback from "../../wasm/jbig2_nowasm_fallback.js";
import * as openjpegFallback from "../../wasm/openjpeg_nowasm_fallback.js";
const carried = {
  "jbig2_nowasm_fallback.js": jbig2Fallback,
  "openjpeg_nowasm_fallback.js": openjpegFallback,
};
`;
const decoders = {
  name: "decoders",
  setup(build) {
    build.onLoad({ filter: /pdf\.worker\.mjs$/ }, (file) => {
      const source = readFileSync(file.path, "utf8");
      if (!source.includes(fetched) || source.indexOf(fetched) !== source.lastIndexOf(fetched)) throw new Error("pdf.js no longer loads its decoders this way");
      return { contents: carried + source.replace(fetched, "carried[this._noWasmFilename]") };
    });
  },
};

// textglide spells text the way English does. Chinese and Japanese put no space where a line wraps or
// where justified letters stand a little apart, end sentences with their own stops, and some PDFs
// name their characters by the look-alike radicals (U+2F00 on).
// Known limit: the rows of a Chinese or Japanese table run together, as nothing tells them from wraps.
const eastAsian = {
  "text.js": [
    [/(\/\^\\s\/u\.test\(trimmedPart\))\)/g, 2, "$1 && !unspaced(clean, trimmedPart))"],
    [/result \+= " " \+ piece/g, 1, 'result += (unspaced(result, piece) ? "" : " ") + piece'],
    [/SENTENCE_END_CHARS = new Set\(\[/g, 1, '$&"。", "！", "？", '],
    [/LIGATURE_RE = \/\[/g, 1, "$&\\u2F00-\\u2FDF"],
    [/LIGATURE_MAP\[m\] \?\? m/g, 1, '$&.normalize("NFKC")'],
  ],
  "layout.js": [[/em \* 0\.11/g, 1, "em * (unspaced(stitchedText, firstChar) ? 0.2 : 0.11)"]],
};
const unspaced = `
const UNSPACED = /[\\u3000-\\u30ff\\uff00-\\uffef\\p{Script=Han}]/u;
const unspaced = (before, after) => UNSPACED.test([...before.slice(-2)].at(-1) ?? "") && UNSPACED.test([...after.slice(0, 2)][0] ?? "");
`;
const eastAsianText = {
  name: "east-asian-text",
  setup(build) {
    build.onLoad({ filter: /textglide[\\/]dist[\\/](text|layout)\.js$/ }, (file) => {
      let source = readFileSync(file.path, "utf8");
      for (const [found, times, next] of eastAsian[path.basename(file.path)]) {
        if (source.match(found)?.length !== times) throw new Error(`textglide no longer has ${found}`);
        source = source.replace(found, next);
      }
      return { contents: source + unspaced };
    });
  },
};

const bundle = (name, plugins = [], mangleIdentifiers = true) =>
  build({
    entryPoints: [path.join(here, `${name}.ts`)],
    outfile: path.join(here, `${name}.js`),
    bundle: true,
    minifyWhitespace: true,
    minifySyntax: true,
    minifyIdentifiers: mangleIdentifiers,
    format: "iife",
    target: "es2022",
    plugins,
  });
await Promise.all([
  bundle("viewer"),
  bundle("viewer_enhanced"),
  bundle("code_preview", [], false),
  bundle("pdf", [decoders, eastAsianText]),
]);

const cmaps = path.join(pdfjs, "cmaps");
writeFileSync(
  path.join(here, "pdf.cmaps.json"),
  JSON.stringify(
    Object.fromEntries(
      readdirSync(cmaps)
        .filter((name) => name.endsWith(".bcmap"))
        .sort()
        .map((name) => [name.slice(0, -6), readFileSync(path.join(cmaps, name)).toString("base64")]),
    ),
  ),
);
