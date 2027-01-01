# Nitrogen LLM design system

Terminal interface with the OpenCode look: OpenMono and Inter, the OpenCode grey scale, link blue,
hairline borders, small radii and no shadows. Light and dark themes follow the OS by default.

## Tokens

| Role | Light | Dark |
| --- | --- | --- |
| Canvas | `#fbfbfb` | `#0c0c0c` |
| Weak surface | `#f5f5f5` | `#161616` |
| Panel surface | `#eeeeee` | `#1a1a1a` |
| Hover | `#eeeeee` | `#1a1a1a` |
| Active | `#e0e0e0` | `#242424` |
| Strong ink | `#161616` | `#fafafa` |
| Body text | `#5c5c5c` | `#aeaeae` |
| Weak text | `#6b6b6b` | `#8f8f8f` |
| Hairline | `#e0e0e0` | `#2e2e2e` |
| Strong hairline | `#d2d2d2` | `#4b4b4b` |
| Code surface | `#f5f5f5` | `#161616` |
| Link, focus ring, selection | `#3b5cf6` | `#6b8fff` |

Primary buttons and active states use ink on canvas or canvas on ink. Link blue is the only hue and
is used for links, focus rings and text selection. No shadow, no gradient, no glow.

## Type

Two families, both bundled under the SIL OFL from the OpenCode site:

- **OpenMono** (400 / 700) for UI, labels, buttons, code and the composer.
- **Inter** (variable 100–900) for reading text in the transcript.

Fallbacks are system monospace and system sans stacks. No serif, no italic.

| Role | Family | Size | Weight |
| --- | --- | --- | --- |
| Home headline | OpenMono | 30px | 700 |
| Section heading | OpenMono | 14px | 700 |
| Prose / reading text | Inter | 14.5px | 400 |
| Controls | OpenMono | 11.5px | 400 / 700 |
| Meta / labels | OpenMono | 10px | 400 / 700 |

## Shape and depth

- Radii: 4px for buttons, chips and rows; 6px for inputs, panels and the composer; 8px for modals.
- Structure is drawn with 1px hairlines. Depth comes from a background shift, never a shadow.
- Focus rings: 2px solid link blue, offset 2px.

## App layout

- **Left rail (252px):** wordmark, `+ New session`, sessions list, models list (Auto route, local
  models, import), foot with theme and settings.
- **Centre:** 42px topbar with the session title and text actions (no Agent button); reading column
  (max 780px) with a document transcript; user turns carry a 2px ink bar; assistant tool calls are
  compact one-line rows. Composer at the bottom with a `>` prompt prefix and a footer line showing
  mode and route. Agent mode is always on for cloud models; the footer shows `agent` or `workforce`
  for cloud targets and `local · plain chat` for local targets.
- **Right panel (292px):** Session header with live state, route details, context readouts
  (first token, speed, tokens, latency), sampling sliders and the local OpenAI endpoint.
- **Modals:** centred panels over a dimmed backdrop. Command palette (`Cmd/Ctrl-K`) with a 46px input
  and `[aria-selected]` rows. Agent settings open from **Settings → Agent → Agent settings…** or the
  command palette; there is no Agent toggle.

## Website

The site mirrors the app: 1120px frame with full-height hairlines, OpenMono for headings, labels and
code, Inter for paragraphs, download tabs with 2px ink underline, a dark terminal preview band, `[*]`
feature lines, `Fig N.` captions, plus/minus FAQ items and an outlined checksum list. Link blue is
used for focus rings and selection. No shadows, no scripts.

## Rules

- Use only the OpenCode grey scale and link blue; do not add another accent, shadow or gradient.
- Use OpenMono for UI and Inter for reading text; do not add a serif or italic.
- Keep labels lower-case and short. Use `[*]` for feature lists and `Fig N.` for captions.
- Prefer concrete numbers and plain statements over marketing claims.
