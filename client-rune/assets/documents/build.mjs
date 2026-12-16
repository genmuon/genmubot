// npm run build:documents: writes viewer.js, viewer_enhanced.js, code_preview.js, pdf.js and pdf.cmaps.json beside this file.
import { build } from "esbuild";
import { readFileSync, readdirSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";

const here = import.meta.dirname;
const pdfjs = path.dirname(createRequire(import.meta.url).resolve("pdfjs-dist/package.json"));

// pdf.js fetches its JavaScript decoders for JBIG2 and JPEG 2000 pictures by address when a file
// needs one. The preview page may fetch nothing, so they are compiled in and those two imports are
// pointed at them.
const fetched = /import\(\s*(?:\/\*.*?\*\/\s*)*path\)/g;
const carried = `import * as carriedJbig2 from "../../wasm/jbig2_nowasm_fallback.js";
import * as carriedOpenjpeg from "../../wasm/openjpeg_nowasm_fallback.js";
const carried = { jbig2: carriedJbig2, openjpeg: carriedOpenjpeg };
`;
const decoders = {
  name: "decoders",
  setup(build) {
    build.onLoad({ filter: /pdf\.worker\.mjs$/ }, (file) => {
      const source = readFileSync(file.path, "utf8");
      if (source.match(fetched)?.length !== 2) throw new Error("pdf.js no longer loads its decoders this way");
      return { contents: carried + source.replace(fetched, "carried[path.match(/(jbig2|openjpeg)_nowasm_fallback/)[1]]") };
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
  bundle("pdf", [decoders]),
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
