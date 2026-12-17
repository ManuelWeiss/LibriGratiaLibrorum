// Generates frontend/src/tokens.css from repo-root tokens.json (the DTCG
// export of DESIGN.md). Run from frontend/: `node scripts/generate-tokens.mjs`.
// The file is checked in; regenerate after any DESIGN.md token change.
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const tokens = JSON.parse(readFileSync(join(here, "..", "..", "tokens.json"), "utf-8"));
const out = join(here, "..", "src", "tokens.css");

const hex = (v) => v.$value.hex;
const dim = (v) => `${v.$value.value}${v.$value.unit}`;

const lines = [];
lines.push("/*");
lines.push(" * GENERATED from tokens.json (DTCG export of DESIGN.md) — do not");
lines.push(" * edit by hand. Regenerate with: node scripts/generate-tokens.mjs");
lines.push(" * (run from the frontend/ directory).");
lines.push(" *");
lines.push(" * Hand-maintained sections (marked, not token-derived): the");
lines.push(" * universal :focus-visible rule, the derived spacing/layout");
lines.push(" * shims at the end (pixel-identical copies of pre-Phase-0 values");
lines.push(" * that have no DESIGN.md token yet), and the dark-scheme");
lines.push(" * banner/info overrides (DESIGN.md defines no dark banner/info");
lines.push(" * tokens). Shims exist only so style.css/reader.css carry no");
lines.push(" * design literals; promoting them requires a DESIGN.md change");
lines.push(" * through Hermes, never an ad-hoc value here.");
lines.push(" */");
lines.push("");
lines.push(":root {");
lines.push("  color-scheme: light dark;");
for (const [name, v] of Object.entries(tokens.color)) {
  if (name.startsWith("$") || name.startsWith("dark-")) continue;
  lines.push(`  --color-${name}: ${hex(v)};`);
}
lines.push("");
for (const [name, v] of Object.entries(tokens.spacing)) {
  if (name.startsWith("$")) continue;
  lines.push(`  --spacing-${name}: ${dim(v)};`);
}
lines.push("");
for (const [name, v] of Object.entries(tokens.rounded)) {
  if (name.startsWith("$")) continue;
  lines.push(`  --rounded-${name}: ${dim(v)};`);
}
lines.push("");
lines.push("  /* One family (DESIGN.md Typography): the DTCG fontFamily is");
lines.push("   * just `system-ui`; the prose stack below is normative. */");
lines.push('  --font-family: system-ui, -apple-system, "Segoe UI", sans-serif;');
for (const [name, v] of Object.entries(tokens.typography)) {
  if (name.startsWith("$")) continue;
  const val = v.$value;
  lines.push(`  --font-size-${name}: ${val.fontSize.value}${val.fontSize.unit};`);
  lines.push(`  --font-weight-${name}: ${val.fontWeight};`);
  lines.push(`  --line-height-${name}: ${val.lineHeight};`);
}
lines.push("");
lines.push("  /* Focus ring (DESIGN.md Components): universal, one rule. */");
lines.push("  --focus-ring-width: 2px;");
lines.push("  --focus-ring-offset: 2px;");
lines.push("  --focus-ring-color: var(--color-primary);");
lines.push("");
lines.push("  /* ── Hand-maintained shims: no DESIGN.md token (see header). ── */");
lines.push("  /* Derived spacing (composites of the token scale, px-exact at");
lines.push("   * the 16px root font size so computed values are identical). */");
lines.push("  --spacing-6: 6px; /* 0.375rem */");
lines.push("  --spacing-12: 12px; /* 0.75rem */");
lines.push("  --spacing-48: 48px; /* 3rem */");
lines.push("  --border-width-thick: 2px; /* active-nav underline 2px */");
lines.push("  /* Layout widths copied pixel-identical (no width tokens exist). */");
lines.push("  --layout-container-max: 1100px;");
lines.push("  --layout-form-max: 420px;");
lines.push("  --layout-hero-max: 640px;");
lines.push("  --layout-facet-width: 220px;");
lines.push("  --layout-card-min: 180px; /* also the author-strip card basis */");
lines.push("  --layout-wide-min: 192px; /* 12rem: author header basis, action mins */");
lines.push("  --layout-cover: 160px; /* book-head cover; user input min-width */");
lines.push("  --layout-meta-col: 140px;");
lines.push("  --layout-reader-min: 384px; /* 24rem */");
lines.push("  --layout-toc-max: 288px; /* 18rem */");
lines.push("  --layout-field-min: 38.4px; /* 2.4rem */");
lines.push("  --layout-field-pad-y: 9.6px; /* 0.6rem */");
lines.push("  --font-size-brand: 14.4px; /* 0.9rem */");
lines.push("  --reader-border: #ccc;");
lines.push("  --font-family-reader: system-ui, sans-serif;");
lines.push("}");
lines.push("");
lines.push("@media (prefers-color-scheme: dark) {");
lines.push("  :root {");
for (const [name, v] of Object.entries(tokens.color)) {
  if (!name.startsWith("dark-")) continue;
  lines.push(`    --color-${name.slice(5)}: ${hex(v)};`);
}
lines.push("    /* Dark banner/info: DESIGN.md has no dark tokens for these");
lines.push("     * roles; values copied from the pre-Phase-0 stylesheet. */");
lines.push("    --color-banner-bg: #450a0a;");
lines.push("    --color-banner-fg: #fecaca;");
lines.push("    --color-info-bg: #172554;");
lines.push("    --color-info-fg: #dbeafe;");
lines.push("  }");
lines.push("}");
lines.push("");
lines.push("/* Universal keyboard focus (DESIGN.md Components): 2px primary");
lines.push(" * outline + 2px offset on every interactive element. Replaces");
lines.push(" * the author-header-only rule; one rule, not per-component. */");
lines.push("a:focus-visible,");
lines.push("button:focus-visible,");
lines.push("input:focus-visible,");
lines.push("select:focus-visible,");
lines.push("textarea:focus-visible,");
lines.push("[tabindex]:focus-visible {");
lines.push("  outline: var(--focus-ring-width) solid var(--focus-ring-color);");
lines.push("  outline-offset: var(--focus-ring-offset);");
lines.push("}");
lines.push("");
writeFileSync(out, lines.join("\n"));
console.log(`wrote ${out}`);
