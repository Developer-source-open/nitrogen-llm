# Nitrogen LLM design note

Direction: a lab instrument and a field notebook. The app should feel like a quiet measuring tool left on a desk: paper, ink, hairline rules, one signal colour that marks live state and the primary action. It should not look like a marketing page or a generic chat product.

## Type

| Role | Family | Size / line height | Notes |
| --- | --- | --- | --- |
| Prose | Literata (OFL) | 17px / 1.68 | Reading column, answers and user text; 16.5px for user turns; 68ch max width |
| Empty title | Literata 400 | 33px / 1.16, −0.018em | One sentence that does real work: "Ask anything. No account. No key." |
| UI titles / names | Literata 500–600 | 14–21px | Thread titles, model names, modal titles |
| Metadata | IBM Plex Mono (OFL) 400–600 | 10–12.5px | Provider names, model ids, tokens/sec, latency, queue, labels |
| Numbers | IBM Plex Mono with `font-variant-numeric: tabular-nums` | 13.5px in readouts | Tokens/sec, latency, counts |

Fonts are bundled as WOFF2 with their OFL licence files in `crates/app/ui/public/fonts/`. No network font requests.

Scale tokens: `--text-2xs: 10px`, `--text-xs: 10.5px`, `--text-sm: 11.5px`, `--text-ui: 12.5px`, `--text-body: 17px`.

Type rules: labels use small spaced uppercase mono (10–10.5px, 0.09–0.15em tracking) only where the label is real instrument metadata. Prose never borrows the mono face. There is no italic accent word in headings and no centred hero.

## Palette

One signal accent (vermillion) in two themes. No gradients, no glow, no stacked shadows.

| Token | Light (warm paper) | Dark (near-black) | Use |
| --- | --- | --- | --- |
| `--paper` | `#F2EEE5` | `#151513` | Main reading surface |
| `--paper-raised` | `#EAE5D9` | `#1B1A17` | Left rail, modal footers, hover |
| `--paper-panel` | `#ECE7DB` | `#181715` | Instrument panel |
| `--paper-sunk` | `#E7E1D3` | `#201F1B` | Pressed/sunken surfaces |
| `--ink` | `#1B1A16` | `#ECE7DB` | Primary text, rules on active controls |
| `--ink-soft` | `#544F44` | `#AAA497` | Secondary prose, labels |
| `--ink-faint` | `#6C6659` | `#8F897C` | Metadata, captions (kept ≥ 4.5:1 on paper) |
| `--rule` | `#CFC8B8` | `#2E2C26` | 1px hairlines |
| `--rule-strong` | `#A49C8B` | `#4A463D` | Control borders, section heads |
| `--accent` | `#BE3B12` | `#FF6B3D` | Single signal accent: live marks, primary button, focus ring |
| `--accent-hover` | `#9D2F0C` | `#FF855C` | Hover on primary |
| `--accent-text` | `#9D2F0C` | `#FF9A78` | Accent-coloured text on paper (contrast-safe) |
| `--accent-soft` | `rgba(190,59,18,.09)` | `rgba(255,107,61,.12)` | Error banner wash only |
| `--on-accent` | `#FFF8F2` | `#1B120D` | Text on the accent fill |
| `--selection` | `#E4D9C6` | `#2A2620` | Text selection, palette selected row |
| `--code-bg` | `#E9E3D5` | `#1E1C18` | Code blocks and inline code |

Contrast notes: primary text is about 15:1 in light and 14:1 in dark. `--accent-text` on `--paper` is about 6.6:1 (light) and 8.1:1 (dark) for small accent text. Rules are decorative; controls always have text labels or `aria-label`. Status never relies on colour alone: live/off dots are paired with words ("live", "unreachable", queue text), and the active thread/model also has a 2px accent bar and background change.

Themes: `System` follows `prefers-color-scheme`, with `Light` and `Dark` overrides stored in `settings.json` and applied as `data-theme` on `<html>`. The rail footer button cycles the theme; Settings has an explicit three-way control.

## Spacing and shape

- Base unit 4px. Tokens: `--space-1: 4`, `--space-2: 8`, `--space-3: 12`, `--space-4: 16`, `--space-5: 24`, `--space-6: 32`, `--space-7: 48`.
- Radius: `--radius: 2px`. Corners are square or barely rounded. Status dots and the pulse dot are the only circles; the brand mark and buttons are square.
- Borders: 1px `--rule` for separators, 1px `--rule-strong` for controls, 2px accent bar for active/selected items, 3px left edge for the error banner. No shadow stacks; elevation is shown with a 1px border and a backdrop wash for modals.
- Layout: 3-column grid, `--rail-w: 260px` / fluid reading column capped at `--read-max: 760px` / `--inst-w: 288px`. At 1240px the rail and panel narrow to 224px/256px; at 1120px topbar labels collapse. Window minimum is 1040×680.
- Reading column padding: 30px top / 44px sides / 56px bottom at full width, 28px sides below 1240px. Composer shares the same column and max width.
- Instrument readouts are a 2×2 hairline grid with a full-width cells for provider and model.

## Layout sketch

```
┌──────────────┬──────────────────────────────┬─────────────────┐
│ N NITROGEN   │ Thread title     [model] [...]│ INSTRUMENT   ● live │
│ keyless LLM  ├──────────────────────────────┤─────────────────┤
│ [+ New thread]│                             │ SERVING         │
│ THREADS   12 │  YOU                         │ Auto route      │
│ ▸ thread ... │  question set in prose       │ provider · model│
│              │  ─────────────────────────   │ ┌─────┬─────┐   │
│ MODELS  21c  │  NITROGEN                    │ │tok/s│1st t│   │
│ ◉ Auto route │  Answer as a document,       │ ├─────┼─────┤   │
│ ● Kilo       │  no bubble, code blocks with │ │total│tokens│  │
│ ○ OVH        │  their own copy control.     │ └─────┴─────┘   │
│ ● AI Horde   │                              │ SAMPLING        │
│ Local    2   │                              │ ...             │
│ ⬡ builtin    ├──────────────────────────────┤ ENDPOINT        │
│ [Import…]    │ [Message…                    ]│ [ ] enable      │
│ footer theme │ Enter send · Shift+Enter line│                 │
└──────────────┴──────────────────────────────┴─────────────────┘
```

The reading column is the widest area; answers are full-column prose, not cards. User turns have a small square marker and uppercase mono "YOU" label; assistant turns have a filled accent marker when streaming and a serif model title with mono metrics on the right. There are no avatars.

## Icons and brand mark

A custom 24px grid set drawn in 1.5px strokes with square caps and mitred joins (`crates/app/ui/src/icons.rs`): plus, close, check, arrow-up, stop, copy, trash, search, hub, import, sliders, sun, moon, monitor, chevron-down, refresh, chip, cloud, route, terminal, warning, arrow-left, arrow-right, book, clock, keyboard. No icon font and no emoji. The brand mark is a thin square with a paper "N" whose diagonal is the single accent colour.

## Motion

Motion is limited to state: a blinking square caret at the streaming edge, a pulsing live dot on active queue/wait readouts, a 2px queue progress bar, and a 140ms toggle knob slide. The palette and modals open without entrance animation. `prefers-reduced-motion: reduce` disables animations and transitions and shows a static caret and dot.

## States and copy

- Boot: "Opening your local data folder… / No account. No key. No telemetry." If boot fails, the error screen names the failure and offers Retry and Quit.
- Empty: "Ask anything. No account. No key." plus a real route table from the last catalog check: one row per provider with live/unreachable state, model count and the actual error if unreachable, and the check time. No fake data. While checking, "Checking live routes…".
- Loading/waiting: "Connecting to <provider>…", "Waiting for the first token from <provider>…", "Queued on AI Horde — position N. Estimated wait: …". Download events show a determinate bar with MB received; loading a local model shows "Loading <model> into memory on <device>."
- Queue choice: "Cloud queue: N ahead. Switch to local?" with a one-click switch button that cancels the cloud wait and starts the built-in local model. Shown for AI Horde queue waits and, on total failure, in the error panel.
- Error: specific wording with provider attempts listed ("<Provider>: <message>"), plus Retry and either Run built-in model locally or (for local failures) Import with a tokenizer / Open Models. Local-only failures do not offer the local fallback again.
- Local fallback banner never claims success before the model answers. First local run states that weights download once and are cached.
- Stop: the composer send button becomes a square Stop control. Cancelling keeps any text already streamed and marks the turn "Stopped by you" only if nothing was received; partial text is kept as the reply with no invented ending.

## Accessibility

- Visible 2px accent focus ring with 2px offset on all interactive elements (`:focus-visible`).
- Dialogs use `role="dialog"`, `aria-modal`, labels, Esc to close, initial focus in the search/first field; the command palette uses `role="listbox"`/`option` with `aria-selected` and arrow-key navigation.
- Live readouts include text, not only colour. Icon-only buttons have `aria-label` and `title`.
- Touch targets: icon buttons are 26–28px in dense rail lists, primary controls 30–34px; the app is desktop-first with a 1040px minimum window width.
- `prefers-reduced-motion` and OS colour scheme are respected. Fonts load locally so the layout works offline.
