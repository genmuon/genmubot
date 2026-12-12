// The server's half of the dictionaries: what the backend sends the app, checked against its source.
import test from "node:test";
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

const locale = (name) =>
  JSON.parse(readFileSync(new URL(`./locales/${name}.json`, import.meta.url), "utf8"));
const han = (text) => /[一-鿿]/.test(text);
const marks = (text) => (text.match(/\{\d+\}/g) ?? []).sort().join();

test("every server line keeps the blanks of its key", () => {
  for (const name of ["en", "ja"])
    for (const [key, line] of Object.entries(locale(name).server))
      assert.equal(marks(line), marks(key), `${name}: ${key}`);
});

test("old and new billing backends show the same localized error", () => {
  const current = "支付暂不可用";
  const previous = "测试支付暂不可用";
  const folder = new URL("./locales/", import.meta.url);
  for (const file of readdirSync(folder).filter((name) => name.endsWith(".json"))) {
    const name = file.slice(0, -5);
    const { server } = locale(name);
    const expected = name === "zh" ? current : server[current];
    assert.ok(expected, name);
    assert.equal(server[previous], expected, name);
  }
});

test("every error the server sends the app is Chinese with its translations", () => {
  const root = new URL("../server/src/", import.meta.url).pathname;
  // Codes the app reads, not words a person does.
  const codes = new Set([
    "needs_approval",
    "needs_secret:{0}",
    "HTTP {0}",
    "Bot has no memory file",
  ]);
  const errors =
    /\b(?:(?:bad|conflict|refused|invalid|unknown)\(|(?:ApiError|Failure|Self)\(\s*[\w:]+,)\s*(format!\(\s*)?"((?:[^"\\]|\\.)*)"/g;
  const dictionaries = { en: locale("en"), ja: locale("ja") };
  for (const file of readdirSync(root, { recursive: true })) {
    if (!file.endsWith(".rs") || /(^|\/)tests(\.rs$|\/)/.test(file)) continue;
    const source = readFileSync(join(root, file), "utf8").split(
      /#\[cfg\(test\)\]\s*mod \w+ \{/,
    )[0];
    for (const [, format, raw] of source.matchAll(errors)) {
      const text = raw.replace(/\\(\\|")/g, "$1");
      let blank = 0;
      const key = format
        ? text.replace(/\{[^{}]*\}/g, () => `{${blank++}}`)
        : text;
      if (codes.has(key)) continue;
      assert.ok(han(key), `${file}: "${key}" is not Chinese`);
      for (const [name, { ui, server }] of Object.entries(dictionaries))
        assert.ok(server[key] ?? ui[key], `${file}: "${key}" has no ${name}`);
    }
  }
});
