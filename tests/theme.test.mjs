import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import {
  COLOR_KEYS,
  DARK_BLUE,
  DEFAULT_GRAPH_COLORS,
  applyTheme,
  contrast,
  kotlinTokens,
  parseKotlinTheme,
  resolveTheme,
} from "../src/theme.ts";

// The example of the Kotlin GitMiro README at v1.0.8 (55969783), verbatim (its "onPrimary" has 9 digits).
const README_V108 = readFileSync(new URL("./fixtures/kotlin-readme-v1.0.8-theme.json", import.meta.url), "utf8");
const README_FIXED = README_V108.replace('"FFFFFFFFF"', '"FFFFFFFF"');

function withKey(key, value) {
  const theme = JSON.parse(README_FIXED);
  if (value === undefined) delete theme[key];
  else theme[key] = value;
  return JSON.stringify(theme);
}

function errorsOf(text) {
  const result = parseKotlinTheme(text);
  assert.ok("errors" in result, `accepted: ${text.slice(0, 80)}`);
  return result.errors;
}

test("the Kotlin README v1.0.8 example is refused only for its 9-digit onPrimary, with a fix-it message", () => {
  const errors = errorsOf(README_V108);
  assert.equal(errors.length, 1);
  assert.match(errors[0], /"onPrimary" has 9 hexadecimal digits; a color has exactly 8/);
});

test("a valid Kotlin theme is normalized to the Kotlin keys, order and case", () => {
  const result = parseKotlinTheme(README_FIXED);
  assert.ok("theme" in result);
  const { theme } = result;
  assert.deepEqual(Object.keys(theme), [...COLOR_KEYS, "isLight", "graphColors"]);
  assert.equal(COLOR_KEYS.length, 28);
  assert.equal(theme.primary, "FF456B00");
  assert.equal(theme.isLight, true);
  assert.equal(theme.graphColors.length, 6);
  // The normalized theme parses again to itself (what Save stores and the dialog shows back).
  assert.deepEqual(parseKotlinTheme(JSON.stringify(theme)).theme, theme);
});

test("missing fields and wrong types are each named", () => {
  assert.deepEqual(errorsOf(withKey("diffComment", undefined)), ['"diffComment" is missing.']);
  assert.deepEqual(errorsOf(withKey("isLight", undefined)), ['"isLight" is missing.']);
  assert.match(errorsOf(withKey("isLight", "true"))[0], /"isLight" must be true or false/);
  assert.match(errorsOf(withKey("primary", 4282870528))[0], /"primary" must be a text value/);
  assert.match(errorsOf(withKey("primary", null))[0], /"primary" must be a text value/);
  const many = JSON.parse(README_FIXED);
  delete many.surface;
  many.error = 1;
  many.extra = "x";
  assert.equal(errorsOf(JSON.stringify(many)).length, 3, "every problem is listed at once");
});

test("colors must be exactly AARRGGBB; a missing or ambiguous alpha is refused", () => {
  assert.match(errorsOf(withKey("primary", "456b00"))[0], /no alpha: write "FF456b00"/);
  assert.match(errorsOf(withKey("primary", "FFF"))[0], /3 hexadecimal digits/);
  assert.match(errorsOf(withKey("primary", "0FF456b00"))[0], /9 hexadecimal digits/);
  for (const bad of ["#FF456b00", "red", "rgb(1,2,3)", "FF456b0g", " FF456b00", "FF456B00\n", ""]) {
    assert.equal(errorsOf(withKey("primary", bad)).length, 1, JSON.stringify(bad));
  }
  assert.ok("theme" in parseKotlinTheme(withKey("primary", "00456b00")), "a transparent color is valid AARRGGBB");
});

test("graphColors is optional, may be empty, and is limited to 32 valid colors", () => {
  const absent = parseKotlinTheme(withKey("graphColors", undefined));
  assert.ok("theme" in absent);
  assert.equal("graphColors" in absent.theme, false);
  assert.deepEqual(kotlinTokens(absent.theme).graphColors, DEFAULT_GRAPH_COLORS);
  const empty = parseKotlinTheme(withKey("graphColors", []));
  assert.deepEqual(kotlinTokens(empty.theme).graphColors, DEFAULT_GRAPH_COLORS, "Kotlin also falls back when empty");
  const valid = parseKotlinTheme(withKey("graphColors", ["80FF0000", "FF00ff00"]));
  assert.deepEqual(kotlinTokens(valid.theme).graphColors, ["#ff000080", "#00ff00"]);
  assert.ok("theme" in parseKotlinTheme(withKey("graphColors", Array(32).fill("FF42A5F5"))));
  assert.match(errorsOf(withKey("graphColors", Array(33).fill("FF42A5F5")))[0], /33 colors; the limit is 32/);
  assert.match(errorsOf(withKey("graphColors", "FF42A5F5"))[0], /must be a list/);
  assert.match(errorsOf(withKey("graphColors", ["FF42A5F5", "blue"]))[0], /"graphColors\[1\]"/);
});

test("oversized, empty and non-object input is refused", () => {
  assert.match(errorsOf(README_FIXED + " ".repeat(64 * 1024))[0], /larger than 64 KB/);
  assert.match(errorsOf("  ")[0], /Paste a Kotlin GitMiro theme/);
  assert.match(errorsOf("{ primary: FF000000 }")[0], /not valid JSON/);
  for (const notObject of ["[]", "null", '"FF000000"', "42"]) assert.match(errorsOf(notObject)[0], /one JSON object/);
});

test("CSS, script and prototype injection attempts are refused and never reach a token", () => {
  for (const value of [
    "FF000000; background: url(https://example.com/x)",
    "var(--ink)",
    "</style><script>alert(1)</script>",
    "expression(alert(1))",
  ]) {
    assert.equal(errorsOf(withKey("background", value)).length, 1, value);
  }
  for (const key of ["--ink", "background-image", "__proto__", "constructor", "style"]) {
    const text = README_FIXED.replace('"isLight"', `${JSON.stringify(key)}: "FF000000", "isLight"`);
    assert.match(errorsOf(text)[0], /Unknown key/, key);
  }
  // Every token a Kotlin theme sets is a hex color or one of two fixed derived values.
  for (const theme of [DARK_BLUE, parseKotlinTheme(README_FIXED).theme]) {
    for (const [name, value] of Object.entries(kotlinTokens(theme).tokens)) {
      assert.match(name, /^--[a-z-]+$/);
      assert.match(value, /^(#[0-9a-f]{6}([0-9a-f]{2})?|color-mix\(in srgb, var\(--ink\) (8|14)%, var\(--surface\)\))$/, `${name}: ${value}`);
    }
  }
});

test("the five modes resolve to the expected palette", () => {
  const custom = parseKotlinTheme(README_FIXED).theme;
  const resolve = (theme, systemLight) => resolveTheme({ theme, custom_theme: custom }, systemLight);
  assert.equal(resolve("system", true).base, "light");
  assert.equal(resolve("system", false).base, "dark", "System follows the OS, both ways");
  assert.equal(resolve("light", false).base, "light");
  assert.equal(resolve("dark", true).base, "dark");
  for (const graphite of ["system", "light", "dark"]) {
    assert.deepEqual(resolve(graphite, true).tokens, {}, "Graphite stays in index.css");
    assert.deepEqual(resolve(graphite, true).graphColors, DEFAULT_GRAPH_COLORS);
  }
  const darkBlue = resolve("dark_blue", true);
  assert.equal(darkBlue.base, "dark");
  assert.equal(darkBlue.tokens["--surface-window"], "#10161e");
  assert.equal(darkBlue.tokens["--surface"], "#1d2630");
  assert.equal(darkBlue.tokens["--ink"], "#ffffff");
  assert.equal(darkBlue.tokens["--diff-added"], "#566f5aaa");
  const customResolved = resolve("custom", false);
  assert.equal(customResolved.base, "light", "isLight decides the base, not the OS");
  assert.equal(customResolved.tokens["--surface-window"], "#e7f2d3");
  assert.equal(customResolved.tokens["--ink"], "#141f00");
  // Custom selected without a theme (the backend refuses to save that): Graphite, not a broken page.
  assert.deepEqual(resolveTheme({ theme: "custom", custom_theme: null }, false).tokens, {});
});

test("unreadable custom colors are nudged until text reaches 4.5:1, and the change is reported", () => {
  const theme = JSON.parse(README_FIXED);
  Object.assign(theme, { onBackground: "FFE7F2D3", onPrimary: "FF456B00", diffLineAdded: "FF141F00" });
  const { tokens, adjustments } = kotlinTokens(parseKotlinTheme(JSON.stringify(theme)).theme);
  const rgb = (hex) => [1, 3, 5].map((at) => parseInt(hex.slice(at, at + 2), 16)).concat(1);
  for (const surface of ["--surface-window", "--surface"]) {
    assert.ok(contrast(rgb(tokens["--ink"]), rgb(tokens[surface])) >= 4.5, surface);
  }
  assert.ok(contrast(rgb(tokens["--on-accent"]), rgb(tokens["--accent"])) >= 4.5);
  assert.ok(contrast(rgb(tokens["--ink"]), rgb(tokens["--diff-added"])) >= 4.5);
  assert.ok(adjustments.some((line) => line.startsWith("onBackground is hard to read")));
  assert.ok(adjustments.some((line) => line.startsWith("onPrimary is hard to read on primary")));
  assert.ok(adjustments.some((line) => line.startsWith("Text is hard to read on diffLineAdded")));
});

test("applying a theme sets the base and replaces the previous theme's tokens", () => {
  const properties = new Map();
  const root = {
    dataset: {},
    style: {
      setProperty: (name, value) => properties.set(name, value),
      removeProperty: (name) => properties.delete(name),
      [Symbol.iterator]: () => [...properties.keys()][Symbol.iterator](),
    },
  };
  properties.set("--graph-width", "40px"); // not a theme token, but cleared too: <html> carries no other
  applyTheme(resolveTheme({ theme: "dark_blue", custom_theme: null }, true), root);
  assert.equal(root.dataset.theme, "dark");
  assert.equal(properties.get("--surface"), "#1d2630");
  applyTheme(resolveTheme({ theme: "system", custom_theme: null }, true), root);
  assert.equal(root.dataset.theme, "light");
  assert.equal(properties.size, 0, "Graphite leaves no Kotlin color behind");
});
