---
name: Product design system
description: One calm, flat, Mac-native look for landing pages, web apps and native macOS apps. Product-specific values (name, logo, brand color) live in a brand overlay.
source: values read from Raycast 2.5–2.8 (frontend CSS, bundled themes, settings window) and from the shipped Popizdim landing page and app
tokens: tokens/tokens.json   # generated: tokens.css, tailwind-theme.css, DesignTokens.swift
colors:
  light:
    background: "#FFFFFF"
    foreground: "#000000"
    accent: "#138AF2"
    error: "#B12424"
    warning: "#C75D07"
    success: "#006B4F"
  dark:
    background: "#0A0E17"
    foreground: "#FFFFFF"
    accent: "#4FA3F8"
    error: "#FF6363"
    warning: "#FF9217"
    success: "#59D499"
  landing:   # marketing page, always dark
    bg: "#0B0D12"
    surface: "#12151C"
    text: "#EEF1F7"
    muted: "#9AA3B8"
    accent: "#3B82F6"
    violet: "#7C5CFF"
typography:
  family: "Inter Variable"
  base-size: 13px
  sizes: [11, 13, 16, 18, 24]
  weights: [400, 500, 600]
  features: ["liga", "calt", "kern", "ss03"]
rounded:
  tile: 6px
  menu-row: 8px
  nav-item: 10px
  control: 12px
  card: 16px
  panel: 20px
  pill: 9999px
spacing: [2, 4, 6, 8, 12, 16, 24, 32, 40, 48, 56]
---

# Product design system

A calm, flat, Mac-native look: a floating frosted sidebar, soft low-contrast
cards, one blue accent, almost no borders. Everything is a **tint of the
foreground color over the background**, so one pair of colors plus an accent
drives both themes.

The same system covers three surfaces:

| Surface            | Where                               | Section |
| ------------------ | ----------------------------------- | ------- |
| App UI (web/Tauri) | settings windows, tools             | 1–7     |
| Landing page       | marketing site, dark only           | 8       |
| Native macOS       | SwiftUI apps                        | 9       |
| Logo               | wordmark in the brand typeface      | 10      |

## 0. How to use this file

1. **Values come from `tokens/tokens.json`**, never from memory. Generate code:
   `node tools/build-tokens.mjs --brand brands/<product>.json --out <dir>` →
   `tokens.css` (CSS variables), `tailwind-theme.css` (Tailwind v4 `@theme`),
   `DesignTokens.swift` (SwiftUI).
2. **Product-specific values live only in a brand overlay** (`brands/<product>.json`):
   name, brand color(s), landing glow. Section 11 lists what is brand and what is system.
3. **Start from the templates**, do not restyle from scratch:
   `templates/landing/` (HTML + CSS kit), `templates/swiftui/` (DesignKit + sample).
4. Screenshots of the reference result are in `references/screenshots/`.

## 1. Visual theme and atmosphere

- Quiet and dense. Content is the interface; chrome is whisper-light.
- Surfaces are separated by tone (a few percent of foreground), not by lines.
- Depth comes from soft layered shadows and a frosted-glass sidebar, not from
  strong borders or gradients on content.
- Color is rare: the accent (on-states, primary buttons, focus) and the icon
  tiles are the only saturated elements. The brand color appears only in the logo
  (and landing glows), never on UI controls.

## 2. Color palette and roles

| Role                | Light     | Dark      | Notes                                         |
| ------------------- | --------- | --------- | --------------------------------------------- |
| Background          | `#FFFFFF` | `#0A0E17` | window and page (deep navy in dark)           |
| Foreground          | `#000000` | `#FFFFFF` | all text and tints derive from it             |
| Accent              | `#138AF2` | `#4FA3F8` | toggles on, primary button, focus             |
| Error / destructive | `#B12424` | `#FF6363` |                                               |
| Warning             | `#C75D07` | `#FF9217` |                                               |
| Success             | `#006B4F` | `#59D499` |                                               |
| Brand (overlay)     | per brand | per brand | logo only, e.g. Popizdim `#DD1E3A` / `#EF4A60` |

Extra palette (available, rarely used): yellow `#F8A300`/`#FFC531`, purple
`#6A3DEC`/`#A485FF`, magenta `#9A1B6E`/`#CF2F98`, sky `#138AF2`/`#56C2FF`.

### Foreground opacity ladder

Every neutral is the foreground color at a fixed opacity: **5 · 10 · 20 · 40 · 60 · 80 %**
(`--ds-fg-5` … `--ds-fg-80`).

| Use                                  | Value        | Token                  |
| ------------------------------------ | ------------ | ---------------------- |
| Primary text                         | foreground   | `--ds-foreground`      |
| Secondary text, descriptions         | 60 %         | `--ds-text-secondary`  |
| Tertiary, placeholder, disabled text | 40 %         | `--ds-text-tertiary`   |
| List hover                           | 5 %          | `--ds-hover`           |
| List selected (nav item)             | 10 %         | `--ds-selected`        |
| Field fill                           | 5 %          | `--ds-field-fill`      |
| Field outline (1 px ring)            | 16 %         | `--ds-field-ring`      |
| Card fill                            | 3.5 %        | `--ds-card-fill`       |
| Card / panel inner hairline          | 7 %          | `--ds-hairline`        |
| Row divider                          | 10 %         | `--ds-divider`         |
| Switch track off                     | 20 %         | `--ds-switch-off`      |
| Secondary button fill / hover        | 15 % / 25 %  | `--ds-button-secondary(-hover)` |

The selected nav item is a **neutral gray** (foreground 10 %), never the accent
color and never bold.

## 3. Typography

- Family: **Inter Variable** (SIL OFL 1.1; `assets/fonts/InterVariable.woff2`),
  system sans as fallback. In native macOS apps the system font (SF Pro) is the default; see section 9.
- OpenType features: `liga`, `calt`, `kern`, `ss03`.
- App base size **13 px**; scale 11 / 13 / 16 / 18 / 24. Weights 400 body,
  500 labels/buttons/fields, 600 rare emphasis.
- Titles are sentence case at body size, weight 500. No uppercase, no tracking.
- Descriptions use secondary text (60 %), 11–12 px, **one line**.

## 4. Component styling

### Sidebar (floating glass panel)

- Inset 8 px from the window, radius **20 px**, width 224 px.
- Fill: background at ~62–86 % + backdrop blur 28 px, saturate 1.5, inner hairline 1 px, panel shadow.
- Nav item: height 32, radius **10**, 2 px gap, 13 px regular. Selected = fg 10 %, hover = fg 5 %.
- Icon tile: **22 px**, radius 6, vertical gradient from `tokens.tiles` (blue, orange, purple,
  sky, green, yellow, gray, pink, red), white 13 px glyph, 0.5 px light edge. Tiles are the only colorful element.
- Bottom of the panel: the active-model/account selector styled exactly like a nav item.

### Cards (settings groups)

- Radius **16**, fill fg 3.5 %, inner hairline 0.5 px (fg 7 %), no heavy shadow.
- Rows: padding 20 × 12, separated by 1 px dividers (fg 10 %). Group title above the card, 8 px gap.

### Fields and dropdowns

- Height 32 (24 small), padding 12, gap 8. Fill fg 5 %, **1 px ring** (fg 16 %), radius **12**.
- Focus: 2 px accent ring. Hover: 1 px accent ring.
- **One line, never wrapped.** If it does not fit, keep the **end** visible (paths, keys, names); full value in the tooltip.
  Only prompt/multi-line editors may wrap.
- Menu: opaque background, radius 16, padding 4, rows radius 8, selected row fg 10 %, panel shadow.

### Buttons

- Secondary: fg 15 % fill, no border, radius 12, hover fg 25 %. Primary: accent fill, white text,
  small shadow, hover brightens. Sizes: sm (px 12, 12 px text), md (px 16, 13 px text).

### Switch

- Pill, 42 × 26 (36 × 16 in Raycast); off = fg 20–30 %, on = accent. Thumb white `#FFFFFFE6`, 22 px, faint shadow.
  Thumb motion `.366s cubic-bezier(.16,-.12,.29,1.31)`, track `.216s`.

## 5. Layout principles

- Spacing (px): 2, 4, 6, 8, 12, 16, 24, 32, 40, 48, 56. Icon sizes 12, 16, 22, 32.
- Window 790 × 620 (min 680 × 570). Sidebar left; content scrolls right with 20 px padding and 20 px between groups.
- Radius scale: 2, 4, 6, 8, 10, 12, 16, 18, 20, 26, full. The OS rounds the window itself.

## 6. Depth and elevation

```
0 1px 1px -1px #0000000d, 0 4px 2px -3px #0000000d, 0 8px 4px -6px #0000000d,
0 12px 40px -12px #0000001a, 0 24px 64px -24px #00000033     /* panel */
```

- Cards: only the 0.5 px hairline; they do not float. Blur steps 6 / 12 / 24 / 36.
- Easing: `cubic-bezier(.16,1,.3,1)` (out-expo) and `cubic-bezier(.34,1.56,.64,1)` (out-back).

### Glass pitfalls (learned the hard way)

- Frosted glass = a translucent panel blurring **soft tinted gradients on an opaque page**
  (accent glow top-left 16 %, brand glow bottom-right 10 %). A see-through window made dimmed
  elements render as mismatched rectangles and hurt text contrast. Keep the page opaque.
- No `backdrop-filter` on cards: each card becomes a stacking context and paints over menus opened in earlier cards.
- WebKit keeps stale text colors in backdrop-filter layers after a runtime theme switch: force a repaint.

## 7. Do and don't

Do: derive neutrals from foreground opacities; keep selected/hover neutral and reserve the accent for
on-states, primary actions and focus; keep fields and descriptions on one line; sentence case.

Don't: uppercase or letter-spaced titles; accent-colored or bold selected nav items; hard borders around
cards or fields; saturated color outside accent, status colors, tiles and the logo; copy Raycast icons,
images or CSS (only measured values and ratios are taken from it).

## 8. Landing page

The marketing page is a **dark-only** sibling of the app UI: same Inter, same accent family, same
"tint over background" logic, but bigger type, glows and gradient. It deliberately uses its own
palette (`--lp-*`); do not force the app palette onto it.

### Palette (`--lp-*`)

| Token          | Value                      | Use                              |
| -------------- | -------------------------- | -------------------------------- |
| `--lp-bg`      | `#0B0D12`                  | page                             |
| `--lp-surface` | `#12151C` / `--lp-surface2` `#181C26` | FAQ rows, CTA block   |
| `--lp-card`    | `#0E1118`                  | feature card base                |
| `--lp-line`    | `rgba(255,255,255,.08)`    | every 1 px border                |
| `--lp-text`    | `#EEF1F7`                  | text                             |
| `--lp-muted`   | `#9AA3B8`                  | lead, notes, nav links           |
| `--lp-body-text` | `#CDD3E3`                | paragraph inside cards           |
| `--lp-accent`  | `#3B82F6` (hover `#2F6FE0`) | primary button, eyebrow         |
| `--lp-violet`  | `#7C5CFF`                  | gradient end, shard              |
| `--lp-brand`   | brand overlay              | hero glow, shards, mark shadow   |

### Type and layout

- H1 `clamp(40px, 6.4vw, 72px)` weight 700; hero H1 `clamp(30px, 8.2vw, 88px)`, one line, no wrap.
  H2 `clamp(30px, 4vw, 46px)` weight 650; H3 20–22 px weight 600. Headings: line-height 1.1, tracking −0.02em.
- Lead `clamp(17px, 2vw, 20px)` in muted, max 560 px (hero 34 em, `text-wrap: balance`). Body 16, small 14, line-height 1.55.
- Container 1120 px, 20 px gutter. Sections 88 px vertical padding (64 on mobile). Header 64 px, sticky, frosted
  (bg 78 % + blur 16 px, saturate 1.4, 1 px bottom line).
- Gradient text (`.grad`): `#6AA5FF → violet`, used on **one** phrase of the H1.

### Components

- **Eyebrow**: 13 px, weight 600, accent on accent 12 %, pill. One per section head.
- **Buttons**: 16 px / weight 600 / padding 14 × 24 / radius 14. Primary = accent + glow shadow
  `0 8px 30px accent 35 %`; ghost = white 5 % fill + `--lp-line` border. Small: 9 × 16, 14 px, radius 10. Press = scale .98.
- **Hero**: header overlaps the hero (`margin-top: -64px`), first screen = 100 svh centered: app icon
  (216 px, radius 58, glow in brand color), H1, lead, two buttons, a one-line note. Behind it four blurred
  **shards** (rotated 28°, blur 34 px, opacity .38) in brand / violet / accent / brand, drifting 14 s, masked to fade out.
- **Feature card**: radius 28, 1 px line, dark base + tint glow rising from the bottom
  (`radial-gradient(120% 70% at 50% 100%, rgba(tint,.32), transparent 70%)`), 44 px icon box, title 22 px,
  one sentence, short bullet list with tinted `·`. One tint color per card, `--tint: r, g, b`.
- **FAQ**: `<details>` rows, radius 16, surface fill, open title turns accent.
- **Closing CTA block**: radius 28, accent glow from the top, one H2, one line, one button.

### Page order

Header → hero (promise + CTA) → proof/stack strip → feature cards (3–9) → how it installs/works →
FAQ → closing CTA → footer. For copy, structure and conversion rules use the
`high-converting-landing-page` skill; this file owns only the visual layer.

### Motion and accessibility

- Reveal on scroll: opacity + 14 px rise, 0.6 s out-expo, via IntersectionObserver; `<noscript>` shows all.
- `prefers-reduced-motion`: no reveal, no shard drift. Keep contrast ≥ 4.5:1 for muted text on `--lp-bg` (`#9AA3B8` passes).
- Add `theme-color`, absolute `og:` tags, real alt text, favicon set from the app icon.

## 9. Native macOS (SwiftUI)

Goal: the same look with **native behavior**. Reuse tokens 1:1, let the system draw controls.

| Aspect            | Rule                                                                                        |
| ----------------- | ------------------------------------------------------------------------------------------- |
| Colors            | `DS.Palette.*` (dynamic NSColor, follows light/dark). Neutrals via `DS.fg(percent)`.        |
| Fonts             | System font (SF Pro) at 11 / 13 / 16 / 18 / 24. Bundle Inter only if the brand needs it.    |
| Controls          | Native `Toggle(.switch)`, `Picker`, `Menu`, `ScrollView`. Tint with `DS.Palette.accent`. Do not rebuild the switch. |
| Surfaces          | `.dsCard()` (fg 3.5 % + 0.5 px hairline, radius 16), `.dsGlassPanel()` (material + hairline + panel shadow, radius 20). |
| Fields            | `.dsField()`: 32 high, radius 12, 1 px ring, hover ring accent. One line.                    |
| Buttons           | `DSButtonStyle(kind:)` primary / secondary, sm / md.                                         |
| Sidebar           | `DSNavRow` + `DSIconTile`; panel inset 8, width 224; selected = fg 10 %.                     |
| Page              | `DSPageBackground`: opaque background + two soft glows. Never a see-through window.          |
| Shadows           | SwiftUI has no spread: radius = blur / 2, apply the layers from `DS.Shadow.panel`.           |
| Window            | 790 × 620, min 680 × 570. The OS rounds corners (26 px on macOS 26).                          |
| Menu bar / tray   | Template (monochrome) images that follow the menu bar; a colored glyph only for recording/warning states.      |
| App icon          | Layered `.icon` (Icon Composer) for macOS 26 plus a flattened `Assets.car` fallback.          |

- **macOS 26 Liquid Glass** (`.glassEffect`): optional upgrade for the sidebar panel, behind
  `#if compiler(>=6.2)` and `if #available(macOS 26, *)`. Not verified in this system: keep
  `.ultraThinMaterial` as the fallback and test on a real macOS 26 machine before relying on it.
- Verified in `references/screenshots/swift-light.png` and `swift-dark.png` (headless window, macOS 14 SDK):
  the switch looks gray there only because the capture window is inactive.
- In Tauri apps the web UI (sections 1–7) is used, and `tokens.css` replaces hand-written variables.

## 10. Logo and wordmark

- The wordmark is the product name set in the brand typeface (Cooper Nouveau Bold Italic),
  in the brand color, **outlined into one SVG path** by `logo/wordmark.py`.
  The SVG needs no font anywhere; only artwork is shipped.
- The typeface is **licensed**. The font file goes in `logo/fonts/` (git-ignored) and is never committed,
  published, or bundled into an app or site. See `logo/fonts/README.md`.
- Colors: brand color on light (`#DD1E3A` for Popizdim), lighter variant on dark (`#EF4A60`) for legibility.
  The brand color is for the logo only; UI controls use the accent.
- A new word in the same typeface: `python3 logo/wordmark.py --text "Name" --font <file> --color "#hex" --out name.svg`.
- Finished example: `logo/examples/popizdim-wordmark.svg`.

## 11. Brand overlay: what is system and what is product

| System (shared by all products)                                            | Product (brand overlay `brands/<name>.json`)            |
| -------------------------------------------------------------------------- | ------------------------------------------------------- |
| Neutral ladder, accent pair, status colors, radii, spacing, type, shadows  | Product name                                            |
| Component recipes (sidebar, cards, fields, switch, landing blocks)          | Brand color pair + stroke colors                        |
| Landing palette, layout and motion                                          | Landing glow color (`brand`, `brandGlow`)               |
| Inter as the UI font                                                        | Wordmark text, app icon artwork                         |

Reference instance: Popizdim (`brands/popizdim.json`): brand red `#DD1E3A` light / `#EF4A60` dark.

## 12. Agent prompt guide

> Use the popizdim-design skill. App UI: Inter 13 px; white/black background with one accent
> (`#138AF2` light, `#4FA3F8` dark); neutrals as foreground opacities 5/10/20/40/60/80 %; cards radius 16
> with fg 3.5 % fill; fields 32 px, radius 12, 1 px ring, no border; nav items 32 px, radius 10, selected =
> fg 10 %; 22 px gradient icon tiles; one-line fields showing the end of long text; layered shadow on floating
> surfaces only. Landing: dark `#0B0D12`, Inter, accent `#3B82F6` + violet gradient on one headline phrase,
> centered hero with app icon and drifting shards, tinted feature cards radius 28, FAQ, closing CTA. Native:
> SwiftUI with DesignTokens.swift + DesignKit.swift, native controls, opaque page with soft glows.

## 13. Provenance and confidence

- **Read from Raycast code:** theme colors, radius/spacing/icon/blur scales, font and base size, opacity ladder,
  field/dropdown/switch metrics, shadow and easing.
- **Measured on screen:** sidebar inset 8 px, nav row 32 px, card radius ~16 px, selected-row tone.
- **Taken from shipped Popizdim code** (authoritative where this file once disagreed): card fill 3.5 %,
  hairline 7 %, field ring 16 %, landing CSS values.
- **Chosen:** control radius 12, switch 42 × 26, glass blur/saturation, tile gradients, brand-red logo exception.
- **Not verified:** SwiftUI kit on macOS 26 / Liquid Glass; landing kit outside Chromium/Safari desktop.

## 14. Popizdim specifics

This copy of the file comes from the global `popizdim-design` skill (canonical source:
`~/.claude/skills/popizdim-design/DESIGN.md`; tokens in `tokens/tokens.json`, brand overlay
`brands/popizdim.json`). Only what is specific to this repository is listed here.

- Brand: Popizdim, wordmark in Cooper Nouveau Bold Italic, `#DD1E3A` light / `#EF4A60` dark
  (`branding/wordmark.py`; the licensed font file is not in the repository).
- Root font size is 15 px, so Tailwind `text-sm` (≈13 px) is the body size.
- The app UI is Tauri/React: `src/styles/theme.css` and `src/App.css` hold the CSS variables. They match the
  generated `tokens.css` (checked); migrating them to the generated file is optional.
- The footer holds only the update status and the version, right-aligned.
- The landing page lives in `~/AntiGravity/popizdim-landing` (Firebase Hosting, auto-deploy from GitHub Actions).
