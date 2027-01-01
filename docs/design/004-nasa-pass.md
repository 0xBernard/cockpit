# 004 — NASA Pass: make it unmistakably NASA (not "NASA-adjacent dark UI")

Follow-up to 003. The project owner's note: current result is generic. Goal: the app should read as flight-hardware documentation come alive — the 1976 NASA Graphics Standards Manual executed as a working console. No stars, planets, rockets, or sci-fi. The DNA is typographic and structural.

## The five signature moves (do all of them)

1. **The Worm wordmark.** Draw "COCKPIT" as an inline SVG wordmark in the manner of the NASA worm (Danne & Blackburn, 1976): monolinear rounded stroke (~uniform stroke width, round caps/joins), geometric arcs and straight segments, tight tracking, NASA red `#FC3D21` on dark / same red on paper. Letters as stroked paths, not a font. Place in the sidebar header (replacing plain "COCKPIT" text) and small in the annunciator strip. If the hand-drawn letters look bad at small size, use it large only and keep mono text for small instances — but do not ship literal Helvetica Bold caps as "the wordmark" and call it done.
2. **The red band.** One continuous NASA-red (`#FC3D21`) horizontal band, 3–4px, full width at the very top of the window (above the annunciator strip). On paper mode it doubles as the manual's signature stripe. This is the single loudest element; nothing else competes with it.
3. **Title-block chrome.** Every major surface gets engineering-drawing furniture, small and disciplined:
   - Corner registration/crop ticks on the main canvas (faint, 1px).
   - A persistent vertical title block on the right edge of the main view (like a drawing sheet): `COCKPIT` / `FLIGHT OPERATIONS CONSOLE` / `DWG NO. CKPT-001` / `REV C` / `SHEET 1 OF 1` / `SCALE —`, stacked mono 9–10px, rotated or stacked, hairline-boxed. Collapsible to a thin rail if it eats width.
   - Every panel header becomes a **figure plate**: `FIG. 01 — SESSION`, hairline rule above and below, mono, with a small right-aligned sheet code (`CKPT-001/01`). Renumber per view.
4. **Helvetica discipline, hard.** Display and panel titles: Helvetica Now Display / Helvetica / Arial stack, tight tracking (−0.02em), flush left, sentence case except codes and directives (NASA, STOP, REV). Mono stays for telemetry. Kill any remaining generic-startup-sans feel. If Helvetica is unavailable, Arial/Helvetica stack — never Inter/Poppins/etc.
5. **Faint construction grid.** App background gets a barely-there engineering grid (24px cells, ~4–5% white on dark / black on paper) plus heavier 120px major lines. Invisible at a glance, legible as "drafting sheet" on inspection. Panels sit ON the grid; grid never on top of content.

## Supporting moves

- **Metadata as spec text.** IDs, session codes, model names render as spec callouts: `SN 0047 · REV C · 2026-12-02`. Use `·` separators, uppercase mono, tabular nums.
- **Checksum/folio footer.** Bottom status bar right side: `FOLIO 002 · CKSM 9F3A` style folio/checksums (derive from real session data where cheap, static otherwise — clearly decorative but plausible; do not fake "live" values).
- **One red per viewport.** `#FC3D21` appears only as: the top band, the wordmark, destructive/critical states, and the single active "master caution"-style element if any. Everything else stays cyan/amber/green on neutral.
- **Light mode becomes the actual manual page**: white `#FFFFFF`, black Helvetica, warm-gray secondary, black 1px rules everywhere, one `#FC3D21` band, generous margins. This should look like a scanned NHB 1430.2 page that happens to be interactive.
- **Empty states** get a figure-plate treatment: `FIG. 00 — NO SIGNAL` + one mono line. No illustration.

## Hard rules (unchanged from 003)

Visual layer only — no stores/transport/IPC/types/logic changes. Both themes work. `svelte-check` 0/0 and `npm run build` must pass. 0–2px radii. No shadows except true overlays. No explanatory copy. Branch `ui/mission-control-rework`, commit on top of `53e2bc5`, do NOT push.

## Acceptance

- `npm run check` and `npm run build` clean.
- Screenshots (Playwright) of: dark chat, dark work mode, dark settings, light mode chat — attached in the final report.
- The wordmark SVG renders crisply at 16px favicon size and ≥120px sidebar size.
- A viewer who has seen the 1976 NASA GSM should say "oh, *that*" within one second — without a single star or planet.
