---
version: alpha
name: Libri gratia librorum
description: Quiet, bookish library UI — reader-first, low chrome, one primary action per view.
colors:
  primary: "#2563eb"
  primary-hover: "#1d4ed8"
  on-primary: "#ffffff"
  ink: "#0f172a"
  muted: "#64748b"
  background: "#f8fafc"
  surface: "#ffffff"
  border: "#e2e8f0"
  danger: "#b91c1c"
  success: "#15803d"
  warning: "#b45309"
  info-bg: "#eff6ff"
  info-text: "#1e3a8a"
  banner-bg: "#fef2f2"
  banner-text: "#7f1d1d"
  dark-primary: "#3b82f6"
  dark-ink: "#f1f5f9"
  dark-muted: "#94a3b8"
  dark-background: "#0f172a"
  dark-surface: "#1e293b"
  dark-border: "#334155"
  dark-danger: "#f87171"
typography:
  h1:
    fontFamily: system-ui
    fontSize: 2rem
    fontWeight: 700
    lineHeight: 1.2
    letterSpacing: "-0.01em"
  h2:
    fontFamily: system-ui
    fontSize: 1.5rem
    fontWeight: 700
    lineHeight: 1.25
  h3:
    fontFamily: system-ui
    fontSize: 1.125rem
    fontWeight: 600
    lineHeight: 1.35
  body-md:
    fontFamily: system-ui
    fontSize: 1rem
    fontWeight: 400
    lineHeight: 1.5
  body-sm:
    fontFamily: system-ui
    fontSize: 0.875rem
    fontWeight: 400
    lineHeight: 1.45
  label:
    fontFamily: system-ui
    fontSize: 0.95rem
    fontWeight: 600
    lineHeight: 1.35
rounded:
  sm: 6px
  md: 8px
  lg: 12px
spacing:
  xs: 4px
  sm: 8px
  md: 16px
  lg: 24px
  xl: 32px
components:
  button-primary:
    backgroundColor: "{colors.primary}"
    textColor: "{colors.on-primary}"
    rounded: "{rounded.sm}"
    padding: 8px 16px
  button-primary-hover:
    backgroundColor: "{colors.primary-hover}"
    textColor: "{colors.on-primary}"
    rounded: "{rounded.sm}"
    padding: 8px 16px
  button-secondary:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.ink}"
    rounded: "{rounded.sm}"
    padding: 8px 16px
  button-danger:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.danger}"
    rounded: "{rounded.sm}"
    padding: 8px 16px
  input:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.ink}"
    rounded: "{rounded.sm}"
    padding: 8px 12px
    height: 40px
  card:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.ink}"
    rounded: "{rounded.lg}"
    padding: "16px"
  nav-link:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.muted}"
    typography: "{typography.body-sm}"
  nav-link-active:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.ink}"
    typography: "{typography.label}"
  banner-error:
    backgroundColor: "{colors.banner-bg}"
    textColor: "{colors.banner-text}"
    rounded: "{rounded.md}"
    padding: "12px 16px"
  banner-info:
    backgroundColor: "{colors.info-bg}"
    textColor: "{colors.info-text}"
    rounded: "{rounded.md}"
    padding: "12px 16px"
  badge-done:
    backgroundColor: "{colors.success}"
    textColor: "{colors.on-primary}"
    rounded: "{rounded.sm}"
    padding: "2px 8px"
    typography: "{typography.body-sm}"
  badge-running:
    backgroundColor: "{colors.primary}"
    textColor: "{colors.on-primary}"
    rounded: "{rounded.sm}"
    padding: "2px 8px"
    typography: "{typography.body-sm}"
  badge-failed:
    backgroundColor: "{colors.danger}"
    textColor: "{colors.on-primary}"
    rounded: "{rounded.sm}"
    padding: "2px 8px"
    typography: "{typography.body-sm}"
  badge-queued:
    backgroundColor: "{colors.border}"
    textColor: "{colors.ink}"
    rounded: "{rounded.sm}"
    padding: "2px 8px"
    typography: "{typography.body-sm}"
  chip:
    backgroundColor: "{colors.info-bg}"
    textColor: "{colors.info-text}"
    rounded: "{rounded.md}"
    padding: "4px 12px"
    typography: "{typography.body-sm}"
---

## Overview

Libri gratia librorum is a self-hosted ebook library for readers first and
curators second. The UI should feel like a library, not an admin console:
quiet chrome, generous whitespace, covers as the visual anchor, and exactly
**one primary action per view** (Search on Library, Read on Book detail,
Create on list pages). Everything else is secondary, ghost, or behind an
overflow menu.

Principles:

- **Reader-first.** Continue Reading and recently added outrank maintenance
  (Missing, Duplicates, Suggestions) in the information architecture.
- **One primary action.** If two buttons look primary, one of them is lying.
- **No raw values.** Never render a database/code value to a user: language
  codes become names (`en` → English, `UND` → Undetermined), hash prefixes
  never head a group, session prefixes never render.
- **Inline, never modal-native.** Confirmations are inline panels in the same
  visual language; no `window.confirm()`, no browser chrome.
- **Borders, not shadows, for structure.** Cards are separated by a 1px
  border, not elevation. Shadow is reserved for true overlays (menus, the
  sticky bulk bar).
- **Empty states teach.** Every empty state says what the thing is for and
  carries the action to fix it, in place — never a dead-end sentence.

## Colors

Light scheme is normative; dark scheme follows `prefers-color-scheme` with
the `dark-*` tokens below (surface `#1e293b`, ink `#f1f5f9`, muted
`#94a3b8`, border `#334155`, primary `#3b82f6`, danger `#f87171`,
background `#0f172a`). The two schemes map 1:1 by role, never by hex.

- **Primary (#2563eb):** the single interaction color. Links, primary
  buttons, focus rings, active states. Hover darkens to `#1d4ed8`.
- **Ink (#0f172a):** all primary text, headings, value data.
- **Muted (#64748b):** secondary text only (metadata, counts, help). Never
  for actions, never below 0.875rem.
- **Background (#f8fafc) / Surface (#ffffff) / Border (#e2e8f0):** page,
  cards/inputs, 1px dividers. A white cover on a white card must still read —
  cover containers get a visible border (see Components).
- **Danger (#b91c1c):** destructive text and destructive-solid fills only.
- **Success (#15803d) / Warning (#b45309):** status semantics on badges and
  banners. Success is new (no token existed before this spec).
- **Info (#eff6ff / #1e3a8a) and Banner (#fef2f2 / #7f1d1d):** info and
  error banners, filter chips.

## Typography

One family: `system-ui, -apple-system, "Segoe UI", sans-serif`. No webfonts;
the product is self-hosted and offline-friendly.

- **h1 (2rem/700):** page title only. One per page.
- **h2 (1.5rem/700):** section titles on detail pages.
- **h3 (1.125rem/600):** card titles, facet headings, group headings.
- **body-md (1rem/1.5):** default reading text, table cells.
- **body-sm (0.875rem):** metadata lines, counts, badges, chips, nav.
- **label (0.95rem/600):** form field labels — always visible above the
  control; placeholders are hints, never labels.

Data values (years, sizes, dates) use `font-feature: tabular-nums` where
the table has multiple rows. Relative times ("3 days ago") for job and
session timestamps; absolute time as the title attribute.

## Layout

- **Container:** max-width 1100px, centered, 16px page padding. The
  library grid is the only surface that benefits from 1280px, and only with
  5+ columns; keep 1100px until that is proven.
- **Topbar:** 56px, sticky, one row: brand → dropdown nav → user menu.
  Nav is three dropdowns, not flat links: **Browse** (Library, Shelves, Search),
  **Organize** (Collections, Missing, Duplicates, Suggestions), **Admin**
  (Users, Jobs; admin only). Each group is a button opening its links as
  an overlay menu; the group containing the current page is marked
  active on its button. On narrow viewports the dropdowns collapse into
  a single "Menu" button — the group buttons still open inside the
  panel — and the nav must never scroll horizontally; a pill scrollbar
  under links is a bug, not a pattern.
- **User area:** avatar/initials + dropdown (username, role, Log out).
  The bare username string in the topbar reads as an unlabeled value.
- **Page head:** every page uses the same component — h1 left, primary
  actions right, one row, 24px below the topbar. Bare h1s (Shelves,
  Missing, Duplicates, Suggestions) are the inconsistency to remove.
- **Library layout:** search row, then two columns: 220px facet rail +
  results. Facets are available in browse and search alike; active
  selections render as removable `chip`s above the results. The bulk bar
  is sticky at the bottom of the viewport, appears only when selection
  > 0, and holds Add-to-shelf (primary) + an Actions overflow
  (Merge, Edit metadata, Move / Copy).
- **Book detail layout:** header block (cover, h1, meta, primary actions
  Read / Download / Add to shelf) is sticky on scroll. Below it:
  Your progress (compact strip, not a full card), Files, then secondary
  sections (Move / Copy, Match metadata, Edit metadata) in a right rail
  on wide viewports, stacked below on narrow ones. The seven-section
  single-column scroll is the layout to retire.
- **Breakpoints:** 1100px container; 900px (facet rail moves above
  results, actions rail stacks); 700px (tables become stacked rows,
  topbar collapses to Menu button). Tables with >6 columns (Jobs, Users)
  must not overflow the page — they stack or scroll inside their own
  container with sticky first column and sticky Actions.

## Elevation & Depth

- **Resting surfaces:** 1px `{colors.border}` border, no shadow. Cards,
  tables, panels, file rows.
- **Sticky chrome:** 1px border + `box-shadow: 0 1px 2px rgb(15 23 42 / 0.06)`
  (topbar, sticky bulk bar).
- **Overlays only:** menus, dropdowns, confirm panels:
  `box-shadow: 0 8px 24px rgb(15 23 42 / 0.12)`, 12px radius. The
  bulk-edit field picker is an overlay dialog of the same kind:
  a fixed full-viewport backdrop (ink scrim at 40%) plus a
  centered card — backdrop + card together are **one** floating
  layer, not two. The backdrop intercepts pointer events over
  the page behind it; the card closes on backdrop click, Cancel,
  or Escape, focus returns to the triggering Actions button, and
  Tab is looped inside the card while it is open. Merge/Move
  panels stay inline (not overlays).
- Nothing else casts a shadow. Depth signals "this floats above the page"
  and nothing else — there are at most two floating layers at once.

## Shapes

- **sm (6px):** buttons, inputs, selects, badges, checkboxes.
- **md (8px):** banners, chips, facet buttons, table wrappers.
- **lg (12px):** cards, panels, cover containers, confirm panels.
- Covers: 2:3 aspect, `rounded.sm` inner. Missing-cover placeholder shows
  title + author text on the border color, never a bare grey box.
- No pill shapes except badges and chips.

## Components

Every component has four states: rest, hover, focus-visible, disabled.
Focus-visible is always a 2px `{colors.primary}` outline with 2px offset —
currently only author headers have it; it must be universal. Disabled is
`{colors.muted}` text + `cursor: not-allowed`; opacity alone is not a
disabled style.

- **button-primary:** the one primary action per view. `button-primary-hover`
  darkens the fill. Never more than one visible per screen region.
- **button-secondary:** all other actions (Log out, Refresh, Cancel, menu
  items). White fill, ink text, 1px border.
- **button-danger:** destructive actions as outline-danger (Confirm merge,
  Delete shelf, Delete collection). The irreversible confirm step is always
  a separate inline panel that restates the consequence in one sentence —
  no native dialogs.
- **input / select / textarea:** 40px height, 6px radius, visible label
  above (label typography). Helper text uses body-sm muted. Errors render
  under the field, never only as a page banner.
- **card:** 12px radius, 16px padding, 1px border, no shadow. Group cards
  (duplicate/suggestion groups) head with the human title first (book
  title), counts second; implementation identifiers (hashes) are
  debug-detail, shown small and muted or not at all.
- **nav-link / nav-link-active:** body-sm muted; active is label weight,
  ink, 2px underline offset 4px. The active state must be visible without
  color alone — current implementation gets this right; keep it.
- **view-toggle (Grid / List / By author):** a proper segmented control —
  pressed segment is filled `{colors.primary}` with `{colors.on-primary}`
  text. `aria-pressed` alone with identical-looking buttons is a bug (live
  on Library and Shelf detail today).
- **banner-error / banner-info:** single status slot per view, fixed
  position at the top of the content area (never mid-flow between toolbar
  and results, never below the form it belongs to). The slot reserves
  space so banners never shift layout.
- **badge-done / badge-running / badge-failed / badge-queued:** state
  chips for jobs, scans, sync. State is never plain text in a table.
- **chip:** active facet/filter renderings with a remove affordance; the
  chip is the filter's visible state. Clicking a facet twice must not
  silently replace a query — it adds/removes a chip.
- **table:** header row body-sm muted, 1px row dividers, tabular-nums for
  numeric columns, left-aligned text, Actions column sticky-right on
  narrow widths. Abbreviated headers (`Lang`, `Year`) are banned — full
  words or nothing. Unlabeled checkbox columns get a header that says
  what selecting does.
- **book-card:** checkbox above cover is fine, but the metadata line is
  capped at two lines with a hierarchy — authors (ink), then
  series/year/language (muted), then status (progress as a thin progress
  bar, not text). Never more than three facts. Ratings: source rating
  (`★ 8`, labeled "Source") and your rating are distinct components, never
  one string.
- **bulk-bar:** sticky bottom, appears at selection > 0, `N selected` in
  label weight, primary action + overflow. Selection survives pagination
  within a session (a "clear" affordance on the bar); silently wiping on
  page change is a data-loss-shaped bug.
- **bulk-edit (overlay dialog):** heading `Edit N selected books`
  (`role="dialog"`, `aria-modal="true"`, labelled by the heading),
  intro note "Tick the fields to change; unticked fields are left
  unchanged." plus the all-or-nothing sentence. One row per field
  on a fixed grid — tick-box column (checkbox only; the word
  "Apply" is never repeated per row, the accessible name stays
  `Apply {field}`), a 1fr field column (visible label above a
  full-width control, so every input shares the same left/right
  edges regardless of text/number/textarea), and a fixed-width
  action column (Clear, aligned with the control, empty where
  clearing is not offered). Error banners render inside the
  dialog; success dismisses it and re-renders via the one-shot
  flash banner, exactly like the inline panel it replaces. On
  narrow viewports (≤640px) Clear drops under the control
  instead of squeezing the field column.
- **empty-state:** centered icon-free block: body-md ink headline
  ("No shelves yet"), body-sm muted explanation of what it's for, and the
  primary action inline. The create form belongs inside or directly above
  the empty state — a user staring at "This shelf is empty." must not have
  to scroll to find out how to add a book.
- **pagination:** prev/next plus "Showing X–Y of Z" (exists, keep it) plus
  a page-size select. A bare "0 selected" must never be the only count on
  the page — result totals are always visible.

## Do's and Don'ts

Do:

- Put the primary action in the header block, above the fold, on every page.
- Show every total, count, and state as a designed component, not a raw value.
- Keep form controls labeled, 40px tall, with visible focus rings.
- Explain a disabled action once, in place ("Select at least 2 books to
  merge") instead of greying silently.
- Surface progress: Continue Reading is a first-class surface, not a card
  footnote, because the backend already tracks it.

Don't:

- Don't render ISO codes, hashes, session prefixes, MIME types, or byte
  counts to users.
- Don't use placeholder text as a label.
- Don't let the nav scroll horizontally or truncate; collapse it instead.
- Don't show destructive actions in the same visual row as layout toggles.
- Don't use native `confirm()` or any browser-chrome dialog.
- Don't exceed one primary button per view.
- Don't add a new color, radius, or spacing value ad hoc — extend this
  spec first.

## Rendered Review Notes (2026-12-18)

Grounding for the rules above, from a live local run (5 scanned EPUBs, one
shelf, one duplicate group, one missing file), screenshotted page by page:

- **Nav overflows at 780px** — a horizontal pill scrollbar renders under
  the links and the active item truncates to "D" for Duplicates.
- **View toggle has no active state** — Grid/List/By author are visually
  identical; `aria-pressed` only.
- **Bulk bar is always-on noise** — Merge/Edit/Move sit disabled with no
  explanation; the "No shelves yet" notice wedges between toolbar and
  results.
- **Facets are search-only and context-free** — results show no total
  count; facet values are raw codes (`UND (1)`, `Pink, Daniel H. (1)`) and
  clicking one replaces the query.
- **Card metadata is raw and inconsistent** — `Robert, Ludlum, · UND`
  (inverted author, trailing comma, uppercase code) vs `Lauren Child · en`;
  white covers vanish into white cards; card heights vary with title wrap.
- **Book detail has no primary action above the fold** — Read/Download
  are full-filename text links inside the Files table (`Download Blink and
  You Die - Lauren Child.epub`); Size wraps `13.8 / MiB`; the page is
  ~2,400px tall over seven sections. Language renders as `en`.
- **Forms are placeholder-labeled** — Collections, Users, Shelves create
  forms have no visible labels; mode renders as raw `readonly`.
- **Jobs table overflows the page** — 10 columns, raw timestamps, plain-text
  state, no badges, horizontal page scrollbar.
- **Duplicates head with a hash** — `Hash 3ce234223e37…`; the merge bar is
  below the table, off-screen.
- **Shelf detail buries the action** — "Add a book" sits below the empty
  state; Delete shelf shares the header row with the layout toggle.
- **Login form is below the fold** — the hero image pushes the only task
  off-screen at laptop heights.
- **Reader locally is the placeholder frame** — raw `application/epub+zip`
  and `14494639 bytes` shown to users when `reader_base_url` is unset;
  Back-to-book sits below the iframe.
- **Good bones worth keeping:** scan-friendly empty-state copy, "Showing
  X–Y of Z" pagination, active-nav underline, semantic landmarks,
  `aria-current`/`aria-pressed` wiring, inline banners.
