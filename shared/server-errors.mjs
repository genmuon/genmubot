// Reads the sentences a server sends the app out of its Rust source.
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

const errors =
  /\b(?:(?:bad|conflict|[rR]efused|invalid|unknown)\(|(?:ApiError|Failure|Self)\(\s*[\w:]+,)\s*(format!\(\s*)?"((?:[^"\\]|\\.)*)"/g;

/** Every `[file, dictionary key]` under `root`, tests left out; a formatted value is `{0}`, `{1}`… */
export function* sentErrors(root) {
  for (const file of readdirSync(root, { recursive: true })) {
    if (!file.endsWith(".rs") || /(^|\/)tests(\.rs$|\/)/.test(file)) continue;
    const source = readFileSync(join(root, file), "utf8").split(
      /#\[cfg\(test\)\]\s*(?:pub\(crate\) )?mod \w+ \{/,
    )[0];
    for (const [, format, raw] of source.matchAll(errors)) {
      const text = raw.replace(/\\\n\s*/g, "").replace(/\\(\\|")/g, "$1");
      let blank = 0;
      yield [
        file,
        format ? text.replace(/\{[^{}]*\}/g, () => `{${blank++}}`) : text,
      ];
    }
  }
}
