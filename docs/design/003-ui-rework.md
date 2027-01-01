# 003 — UI Rework: Mission Control / NASA GSM / Moody Corporate Futurism

Status: approved direction (the project owner, 2026-12-01). Implementation: Neon (agy) executing on branch `ui/mission-control-rework`.
Source briefs: `/srv/workspace/Art Style References/briefs/merged/04 - NASA Graphics Standards Manual.md`, `15 - Mission control rooms.md`, `20 - Moody corporate futurism.md`. Related: `21 - Flexoki paper.md` (available reference, NOT part of this rework).

## Direction in one line

Cockpit is an ops console: **15 gives the semantics (annunciator semantics, telemetry, annunciator strip), 20 gives the finish (near-black surfaces, hairlines, restrained cyan), 04 gives the bones (grid, rules, metadata bars, one red, credible light "printout" mode).**

Explicitly NOT: sci-fi cosplay, glowing teal-orange gradients, rounded glass cards, hex/corporate-memphis illustration, or explanatory UI copy.

## Design tokens (dark, default)

Ground and surfaces (from 20, deepened toward 15):
- `--bg-canvas: #0B0D10` · `--bg-sidebar: #101318` · `--bg-surface: #14181E` · `--bg-elevated: #1A1F27` · `--bg-input: #0E1116` · `--bg-code: #0D1015`
- Step depth comes from surface steps + 1px hairlines, never blur shadows. Popover shadow only for true overlays.

Lines:
- `--line: #242B34` (hairline) · `--border-strong: #34404B` (20's structural border) · focus `#22C7E8`
- 0–2px radii everywhere; 4px max on dialogs. No 8px+ rounded cards.

Text:
- `--text-primary: #E8EDF0` · `--text-secondary: #9AA7B2` · `--text-muted: #66727F`

Accents (15 semantics on 20's restraint):
- `--accent-cyan: #22C7E8` (active/interactive; `#5FD4F0` hover) — the ONLY brand accent
- `--accent-amber: #D88A32` / badge `#F0B55D` — warning/exception
- `--accent-red: #E07A68` (15's muted signal red; 20's `#F06A5E` acceptable) — critical only, always with icon + text
- `--accent-green: #65C18C` — nominal/success
- NASA red `#C92618` is reserved for the light theme's single alert band and destructive actions, never as a general accent.

Type:
- Body/UI: **IBM Plex Sans** (fallback system-ui). Mono: **IBM Plex Mono** with `tabular-nums` — all telemetry, IDs, timestamps, counts, code.
- Labels: 11–12px, 600, uppercase, +0.08em. Body 14/20. Controls 14–16. Panel titles 15–16/600. Page titles 20–24/600, tracking −0.01em. Key metrics 28–32 mono.
- If webfont loading is unacceptable, fall back to system-ui + ui-monospace; do NOT substitute Inter/Roboto.

## Layout grammar (04 + 15)

- **Annunciator strip**: 40–48px top bar. Left: view title in mono caps + breadcrumb. Center/right: live status cells (model, provider, session, connection) as mono cells separated by 1px vertical rules — cyan dot = active, amber = exception, red = fault. No prose.
- **Metadata bars**: section headers are 1px-ruled rows: left mono label, right mono value/action. No card chrome around sections; the rule IS the structure.
- **12-col grid**, 24px gutters; console modules align to it. Message stream stays fluid; sidebar 260–280px fixed; right drawer 320–360px.
- **Light "printout" mode** (04): paper white `#FFFFFF`/`#F5F4F1`, ink `#111`, warm gray `#63605B` muted, `#C92618` single red, hairline `#C9C6C0` rules, Helvetica-ish stack (system-ui acceptable). Same layout, zero shadows — this is the docs/settings/empty-state register. Toggle stays in settings.

## Component notes

- **Sidebar**: mono section labels, 1px rules between groups, active row = surface step + 2px cyan left bar (not filled pill). Gate/Chain badges stay, restyled as bordered mono chips.
- **Message stream**: user messages as hairline-bordered blocks (no bubbles), assistant plain on canvas; code blocks `--bg-code` with 1px border and a mono header strip (lang + copy). Timestamps mono, muted, right-aligned on hover only.
- **Composer**: single hairline-bordered well, mono placeholder, annunciator-style status row beneath (model · tokens · state). Send = solid cyan, dark text.
- **Settings/docs surfaces**: switch to the 04 printout register (light, ruled, metadata columns) — this is where the NASA manual look is most literal.
- **Empty states / errors**: one line, mono, muted. No illustration, no cheer.
- **Motion**: 60–120ms linear/ease-out; no springs, no glow except a ≤8px cyan glow on the single live trace/active indicator.
- **Copy**: zero explanatory helper text. Status words and values only. (The project owner's standing rule.)

## Acceptance criteria

1. `npm run check` (svelte-check) and `npm run build` pass in `ui/`.
2. No behavior/store/transport changes — visual layer only (app.css, components' markup/styles).
3. Both themes work; dark is default.
4. No new dependencies unless unavoidable; Plex via local/fontsource or system fallback.
5. Work on branch `ui/mission-control-rework`; do not push; leave commits for review.
