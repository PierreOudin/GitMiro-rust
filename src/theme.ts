// GM-79: themes. System, Light and Dark are the Graphite palettes of index.css; Dark Blue and Custom are Kotlin GitMiro
// color schemes (`ColorsScheme.kt`), mapped onto the same CSS tokens. See docs/gm79-themes.md.

export type ThemeMode = "system" | "light" | "dark" | "dark_blue" | "custom";

export const COLOR_KEYS = [
  "primary", "primaryVariant", "onPrimary", "secondary", "onSecondary", "onBackground", "onBackgroundSecondary",
  "error", "onError", "background", "backgroundSelected", "surface", "secondarySurface", "tertiarySurface", "addFile",
  "deletedFile", "modifiedFile", "conflictingFile", "dialogOverlay", "normalScrollbar", "hoverScrollbar",
  "diffLineAdded", "diffContentAdded", "diffLineRemoved", "diffContentRemoved", "diffKeyword", "diffAnnotation",
  "diffComment",
] as const;

type ColorKey = (typeof COLOR_KEYS)[number];
/** Colors are `AARRGGBB`, 8 hexadecimal digits, as Kotlin GitMiro writes them. */
export type KotlinTheme = Record<ColorKey, string> & { isLight: boolean; graphColors?: string[] };
export type Settings = { theme: ThemeMode; custom_theme: KotlinTheme | null };
export type LoadedSettings = { settings: Settings; notice: string | null };

export const THEME_MODES: Array<{ mode: ThemeMode; label: string }> = [
  { mode: "system", label: "System" },
  { mode: "light", label: "Light" },
  { mode: "dark", label: "Dark" },
  { mode: "dark_blue", label: "Dark Blue" },
  { mode: "custom", label: "Custom" },
];

export const DEFAULT_SETTINGS: Settings = { theme: "system", custom_theme: null };
/** Same limits as `src-tauri/src/settings.rs`; the Kotlin README example is about 1.3 KB. */
export const MAX_THEME_BYTES = 64 * 1024;
export const MAX_GRAPH_COLORS = 32;

/** Kotlin `defaultGraphColors`, the graph colors of every built-in theme here. */
export const DEFAULT_GRAPH_COLORS = ["#42a5f5", "#ef5350", "#78909c", "#ff7043", "#66bb6a", "#ec407a"];

/** Kotlin `darkBlueTheme` (`theme/Color.kt` at 17ebdde5). Its `onPrimary` is written `0xFFFFFFFFF` there; Compose
 * keeps the low 32 bits, `FFFFFFFF`. No `graphColors`: the defaults. */
export const DARK_BLUE: KotlinTheme = {
  primary: "FF0169CB", primaryVariant: "FF9FD1FF", onPrimary: "FFFFFFFF", secondary: "FFE9C754",
  onSecondary: "FF0E1621", onBackground: "FFFFFFFF", onBackgroundSecondary: "FFCCCBCB", error: "FFC93838",
  onError: "FFFFFFFF", background: "FF10161E", backgroundSelected: "FF2F3640", surface: "FF1D2630",
  secondarySurface: "FF1A2B3D", tertiarySurface: "FF0A335C", addFile: "FF32A852", deletedFile: "FFC93838",
  modifiedFile: "FF0070D8", conflictingFile: "FFFFB638", dialogOverlay: "AA000000", normalScrollbar: "FF888888",
  hoverScrollbar: "FFCCCCCC", diffLineAdded: "AA566F5A", diffContentAdded: "4500FF00", diffLineRemoved: "AA6F585E",
  diffContentRemoved: "45FF0000", diffKeyword: "FFA3CAF1", diffAnnotation: "FFB3AE5F", diffComment: "FF70C290",
  isLight: false,
};

const HEX8 = /^[0-9A-Fa-f]{8}$/;

function colorError(name: string, value: unknown): string | null {
  if (value === undefined) return `"${name}" is missing.`;
  if (typeof value !== "string") return `"${name}" must be a text value of 8 hexadecimal digits AARRGGBB, like "FF42A5F5".`;
  if (HEX8.test(value)) return null;
  if (/^[0-9A-Fa-f]{6}$/.test(value)) return `"${name}" has no alpha: write "FF${value}" for an opaque color (AARRGGBB).`;
  if (/^[0-9A-Fa-f]{1,16}$/.test(value)) {
    return `"${name}" has ${value.length} hexadecimal digits; a color has exactly 8 (AARRGGBB), like "FF42A5F5".`;
  }
  return `"${name}" must be 8 hexadecimal digits AARRGGBB, like "FF42A5F5" (no "#", no CSS).`;
}

/** Checks pasted Kotlin GitMiro theme JSON. Every problem is listed; nothing from the text runs or reaches CSS. */
export function parseKotlinTheme(text: string): { theme: KotlinTheme } | { errors: string[] } {
  if (new TextEncoder().encode(text).length > MAX_THEME_BYTES) {
    return { errors: [`The theme is larger than ${MAX_THEME_BYTES / 1024} KB; a Kotlin GitMiro theme is about 1.5 KB.`] };
  }
  if (!text.trim()) return { errors: ["Paste a Kotlin GitMiro theme (JSON), or load it from a file."] };
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch (error) {
    return { errors: [`This is not valid JSON: ${(error as Error).message}`] };
  }
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    return { errors: ["The theme must be one JSON object { … }, as in the Kotlin GitMiro README."] };
  }
  const input = value as Record<string, unknown>;
  const has = (key: string) => Object.prototype.hasOwnProperty.call(input, key);
  const known = new Set<string>([...COLOR_KEYS, "isLight", "graphColors"]);
  const errors: string[] = [];
  for (const key of Object.keys(input)) {
    if (!known.has(key)) {
      const shown = key.length > 40 ? `${key.slice(0, 40)}…` : key;
      errors.push(`Unknown key "${shown}": a theme has only the 28 Kotlin colors, isLight and graphColors.`);
    }
  }
  for (const key of COLOR_KEYS) {
    const error = colorError(key, has(key) ? input[key] : undefined);
    if (error) errors.push(error);
  }
  if (!has("isLight")) errors.push(`"isLight" is missing.`);
  else if (typeof input.isLight !== "boolean") errors.push(`"isLight" must be true or false (without quotes).`);
  const graph = input.graphColors;
  if (has("graphColors")) {
    if (!Array.isArray(graph)) errors.push(`"graphColors" must be a list of colors, like ["FF42A5F5", "FFEF5350"].`);
    else if (graph.length > MAX_GRAPH_COLORS) errors.push(`"graphColors" has ${graph.length} colors; the limit is ${MAX_GRAPH_COLORS}.`);
    else graph.forEach((color, index) => {
      const error = colorError(`graphColors[${index}]`, color);
      if (error) errors.push(error);
    });
  }
  if (errors.length) return { errors };

  // A new object with the known keys only, in Kotlin order and case (`%08X`).
  const theme = Object.fromEntries(COLOR_KEYS.map((key) => [key, (input[key] as string).toUpperCase()])) as unknown as KotlinTheme;
  theme.isLight = input.isLight as boolean;
  if (Array.isArray(graph)) theme.graphColors = graph.map((color: string) => color.toUpperCase());
  return { theme };
}

type Rgba = [number, number, number, number]; // 0-255, alpha 0-1

function rgba(argb: string): Rgba {
  const byte = (at: number) => parseInt(argb.slice(at, at + 2), 16);
  return [byte(2), byte(4), byte(6), byte(0) / 255];
}

function over([r, g, b, a]: Rgba, [br, bg, bb]: Rgba): Rgba {
  return [r * a + br * (1 - a), g * a + bg * (1 - a), b * a + bb * (1 - a), 1];
}

function mix([r, g, b]: Rgba, [tr, tg, tb]: Rgba, amount: number): Rgba {
  return [r + (tr - r) * amount, g + (tg - g) * amount, b + (tb - b) * amount, 1];
}

function luminance([r, g, b]: Rgba) {
  const channel = (value: number) => {
    const c = value / 255;
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b);
}

/** WCAG contrast ratio of two opaque colors. */
export function contrast(a: Rgba, b: Rgba) {
  const [high, low] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (high + 0.05) / (low + 0.05);
}

function css([r, g, b, a]: Rgba) {
  const hex = (value: number) => Math.round(value).toString(16).padStart(2, "0");
  return `#${hex(r)}${hex(g)}${hex(b)}${a < 1 ? hex(a * 255) : ""}`;
}

const BLACK: Rgba = [0, 0, 0, 1];
const WHITE: Rgba = [255, 255, 255, 1];

/** Moves `color` toward `target` in 10% steps until `passes`; `target` itself is the last step. */
function nudge(color: Rgba, target: Rgba, passes: (color: Rgba) => boolean): Rgba {
  for (let step = 0; step <= 10; step++) {
    const candidate = mix(color, target, step / 10);
    if (passes(candidate)) return candidate;
  }
  return target;
}

export type ResolvedTheme = {
  /** Graphite palette under the tokens, and `color-scheme` of native controls. */
  base: "light" | "dark";
  /** CSS custom properties set on <html>; empty for the Graphite themes. */
  tokens: Record<string, string>;
  graphColors: string[];
  /** Kotlin colors changed for readability, for the preview to explain. */
  adjustments: string[];
};

/** Text tokens: [CSS token, Kotlin key, minimum contrast on both surfaces]. Text needs 4.5:1, the accent (focus
 * rings, selected markers) 3:1, as WCAG asks for text and UI components. */
const TEXT_TOKENS: Array<[string, ColorKey, number]> = [
  ["--ink", "onBackground", 4.5],
  ["--ink-muted", "onBackgroundSecondary", 4.5],
  ["--error", "error", 4.5],
  ["--success", "addFile", 4.5],
  ["--status-removed", "deletedFile", 4.5],
  ["--status-modified", "modifiedFile", 4.5],
  ["--status-conflicting", "conflictingFile", 4.5],
  ["--accent", "primary", 3],
];

/** Maps a Kotlin scheme onto the CSS tokens, nudging colors that would make text unreadable. Kotlin keys without a
 * token (primaryVariant, secondary, onSecondary, onError, secondarySurface, tertiarySurface, scrollbars,
 * diffContent*, diffKeyword, diffAnnotation, diffComment) have no matching element in GitMiro Rust. */
export function kotlinTokens(theme: KotlinTheme): ResolvedTheme {
  const color = (key: ColorKey) => rgba(theme[key]);
  const canvas = theme.isLight ? WHITE : BLACK;
  const window = over(color("background"), canvas);
  const panel = over(color("surface"), window);
  const surfaces = [window, panel];
  const adjustments: string[] = [];
  const tokens: Record<string, string> = {
    "--surface-window": css(window),
    "--surface": css(panel),
    "--surface-hover": "color-mix(in srgb, var(--ink) 8%, var(--surface))",
    // Kotlin draws borders with onBackground at 14% alpha.
    "--border": "color-mix(in srgb, var(--ink) 14%, var(--surface))",
    "--backdrop": css(color("dialogOverlay")),
  };
  const report = (key: string, ratio: number, shown: Rgba, on: string) =>
    adjustments.push(`${key} is hard to read on ${on} (${ratio.toFixed(1)}:1); GitMiro shows ${css(shown)} instead.`);

  const worstOnSurfaces = (candidate: Rgba) => Math.min(...surfaces.map((surface) => contrast(candidate, surface)));
  const shown: Record<string, Rgba> = {}; // each text color as drawn on a panel
  for (const [token, key, minimum] of TEXT_TOKENS) {
    shown[token] = over(color(key), panel);
    const ratio = Math.min(...surfaces.map((surface) => contrast(over(color(key), surface), surface)));
    if (ratio >= minimum) {
      tokens[token] = css(color(key));
      continue;
    }
    const target = worstOnSurfaces(BLACK) > worstOnSurfaces(WHITE) ? BLACK : WHITE;
    shown[token] = nudge(shown[token], target, (candidate) => worstOnSurfaces(candidate) >= minimum);
    report(key, ratio, shown[token], "background/surface");
    tokens[token] = css(shown[token]);
  }
  const ink = shown["--ink"];

  // Button labels on the accent; the hover moves the accent away from the label, so it never loses contrast.
  const accent = shown["--accent"];
  let onAccent = over(color("onPrimary"), accent);
  const accentRatio = contrast(onAccent, accent);
  const awayFrom = (text: Rgba) => (contrast(text, BLACK) > contrast(text, WHITE) ? BLACK : WHITE);
  if (accentRatio < 4.5) {
    onAccent = nudge(onAccent, awayFrom(accent), (candidate) => contrast(candidate, accent) >= 4.5);
    report("onPrimary", accentRatio, onAccent, "primary");
    tokens["--on-accent"] = css(onAccent);
  } else {
    tokens["--on-accent"] = css(color("onPrimary"));
  }
  tokens["--accent-hover"] = css(mix(accent, awayFrom(onAccent), 0.15));

  // Backgrounds under ordinary text: selected rows and diff lines. Faded toward the panel until the text reads.
  for (const [token, key] of [["--accent-soft", "backgroundSelected"], ["--diff-added", "diffLineAdded"], ["--diff-removed", "diffLineRemoved"]] as const) {
    const background = over(color(key), panel);
    const ratio = contrast(ink, background);
    if (ratio < 4.5) {
      const shown = nudge(background, panel, (candidate) => contrast(ink, candidate) >= 4.5);
      adjustments.push(`Text is hard to read on ${key} (${ratio.toFixed(1)}:1); GitMiro shows ${css(shown)} instead.`);
      tokens[token] = css(shown);
    } else {
      tokens[token] = css(color(key));
    }
  }

  const graph = theme.graphColors?.length ? theme.graphColors.map((c) => css(rgba(c))) : DEFAULT_GRAPH_COLORS;
  return { base: theme.isLight ? "light" : "dark", tokens, graphColors: graph, adjustments };
}

export function resolveTheme(settings: Settings, systemLight: boolean): ResolvedTheme {
  if (settings.theme === "dark_blue") return kotlinTokens(DARK_BLUE);
  if (settings.theme === "custom" && settings.custom_theme) return kotlinTokens(settings.custom_theme);
  const light = settings.theme === "light" || (settings.theme !== "dark" && systemLight);
  return { base: light ? "light" : "dark", tokens: {}, graphColors: DEFAULT_GRAPH_COLORS, adjustments: [] };
}

/** Puts a resolved theme on <html>: the Graphite base by attribute, the Kotlin colors as custom properties (CSSOM, so
 * the `style-src 'self'` CSP allows it; values are only colors built above). */
export function applyTheme(theme: ResolvedTheme, root: HTMLElement = document.documentElement) {
  root.dataset.theme = theme.base;
  for (const name of [...root.style].filter((name) => name.startsWith("--"))) {
    if (!(name in theme.tokens)) root.style.removeProperty(name);
  }
  for (const [name, value] of Object.entries(theme.tokens)) root.style.setProperty(name, value);
}
