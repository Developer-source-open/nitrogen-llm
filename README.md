# Nitrogen LLM

A free, keyless LLM chat app written in Rust. Open the window and type. No account, no API key, no install of Python/Ollama/llama.cpp, and no quota or meter in our code. Turn on Agent mode to let a cloud model use tools on your computer inside a workspace you choose, plus reusable skills and optional Composio integrations with your own key. Workforce mode lets the same chosen model act as a lead and as role subagents.

Nitrogen calls free, anonymous public inference routes by default. If those routes are down or the model you picked is not hosted on them, you can run a model in-process on your own machine with [candle](https://github.com/huggingface/candle). The local engine is compiled into the app; weights download on demand and stay in your app-data folder.

The whole codebase is Rust: [Tauri 2](https://tauri.app) shell, [Leptos 0.8](https://leptos.dev) WASM UI, and a shared core crate.

## What it does

- **Cloud by default.** A small automatic router tries live keyless providers in order. It fails over only before the first visible token. After text starts streaming, it finishes or fails on that route; it never silently switches mid-answer.
- **Agent mode (cloud model + local tools).** With Agent on, a cloud model can call tools that run on this computer inside a workspace folder you choose: list files, read files, and (only when you allow it) write files. It can also use enabled skills and Composio integration tools (read-only tools by default; external actions need a separate opt-in). Agent mode never downloads a model and rejects local targets before any weights are touched.
- **Workforce mode (same model, different roles).** In Agent settings, choose **Individual** for one agent or **Workforce** to let the same selected cloud model act as a lead and as role subagents. Three starter roles are built in (Researcher, Builder, Reviewer); add custom roles in **Workforce roles**. The lead can call `delegate_task` to give a role a focused task. Each subagent starts fresh with its role instructions, uses the same model and tool permissions, and reports back to the lead model, which writes the final answer. Subagents cannot delegate again. No second model is downloaded or selected.
- **Skills.** SKILL.md-compatible instruction sets stored in your app data folder. Three starter skills are bundled; you can create, enable, disable and delete custom skills. Enabled skills are added to the agent system prompt.
- **Composio integrations (bring your own key).** Add your own Composio API key in Integrations, browse toolkits, enable the ones the agent may use, and connect accounts through Composio's connect links. The key is stored only on this computer.
- **Live status.** Provider, exact model, queue position (AI Horde), tokens per second, latency to first token, final latency and token counts are shown as they happen. Limits stated by each provider are shown in the UI as operator limits, not hidden.
- **Hugging Face Hub browser.** Search public models without a token, filter to GGUF, inspect files and tags, see whether a live cloud route serves the model, and use it or run it locally when the format is supported.
- **Model import.** Register a `.gguf` or `.safetensors` file from disk, or a public Hugging Face repo id, under a name. Local files are validated (GGUF header/metadata or safetensors header + `config.json`) before registration. Drag a file onto the window to start an import.
- **Local fallback that you choose.** When every cloud route fails or is unavailable, Nitrogen says so and offers to run a small built-in model locally (SmolLM2-135M-Instruct, GGUF, about 105 MB). It never switches silently. AI Horde queue waits show the queue position and offer the same switch.
- **Candle in-process engine.** CPU by default. Optional Cargo features: `metal`, `cuda`, `accelerate`. See [Honest limits](#honest-limits).
- **Optional localhost endpoint.** An OpenAI-compatible server on `127.0.0.1` (default port `11435`, off until you enable it) with `/v1/models` and `/v1/chat/completions`, streaming and non-streaming. No key.
- **Plain files.** Chats, settings and the model registry are JSON files in your OS app-data folder. Settings shows the exact path. No database. No telemetry.
- **UI.** A lab-instrument / field-notebook layout: warm paper or near-black theme, one vermilion signal accent, Literata for prose and IBM Plex Mono for metadata, both bundled under the SIL OFL. Left rail for threads and models, document-style reading column (no chat bubbles), right instrument panel for the live readout and sampling controls. `Cmd/Ctrl-K` opens the command palette.

## Install

Prebuilt installers for tagged releases are built by `.github/workflows/release.yml` and published on the download page at **https://nitrogen-llm.vercel.app** and on the GitHub Releases page:

| OS | Architectures | Artifact |
| --- | --- | --- |
| macOS | Apple Silicon (`arm64`), Intel (`x86_64`) | `.dmg` |
| Windows | `x86_64` | `.msi` |
| Linux | `x86_64`, `arm64` | `.deb` |

The macOS builds are ad-hoc signed but not notarized, and the Windows and Linux builds are unsigned, so the OS shows a warning on first launch. On macOS 15 and newer, try to open the app, then go to System Settings → Privacy & Security and click Open Anyway. On macOS 14 and older, right-click the app and choose Open. If macOS says the app is damaged and asks you to eject the disk image, you have a DMG from 0.4.0 or earlier, which had an invalid bundle signature; download 0.4.1 or newer. On Windows, choose More info → Run anyway. The Linux arm64 build needs a CPU with ARMv8.2 FP16 (see [Honest limits](#honest-limits)).

### Build from source

Prerequisites: Rust stable, the `wasm32-unknown-unknown` target, and [Trunk](https://trunkrs.dev) 0.22+. Linux also needs the Tauri system libraries (see `.github/workflows/ci.yml` for the exact package list).

```sh
rustup target add wasm32-unknown-unknown
cargo install trunk --locked   # or: brew install trunk

git clone <this repository>
cd nitrogen-llm
cargo build --release
```

The app binary is `target/release/nitrogen` (macOS: `target/release/bundle/macos/Nitrogen LLM.app` after `cargo tauri build`). The app crate's `build.rs` runs `trunk build --release` for `crates/app/ui`; installers are built with [Tauri CLI 2](https://tauri.app/start/):

```sh
cargo install tauri-cli --version "^2" --locked
cargo tauri build            # run from crates/app, or pass --config crates/app/tauri.conf.json
```

Run the app during development:

```sh
cargo run --release -p nitrogen-app
```

Run the tests:

```sh
cargo test
```

This runs the shared types, core provider/runtime/endpoint/import tests. The local built-in model smoke test downloads about 105 MB and is ignored by default:

```sh
NITROGEN_TEST_DATA=/tmp/nitrogen-local-smoke \
  cargo test -p nitrogen-core --test import local_target_streams -- --ignored --nocapture
```

## Download page

**https://nitrogen-llm.vercel.app** is a static, download-only page hosted on Vercel. It has no backend, no API functions, and no web chat. Installers live under `site/downloads/` and are served directly from the same origin.

After a tagged release finishes, copy the installers from the GitHub release into `site/downloads/` using the file names shown in `site/index.html`, fill in their sizes and SHA-256 checksums in `site/index.html`, and deploy the `site/` folder:

```sh
vercel deploy site --prod --yes --project nitrogen-llm
```

Installer binaries are not committed to git; `site/downloads/` is ignored.

## Quickstart

1. Launch Nitrogen. The first window opens on a new thread with the automatic cloud route selected.
2. Type a message and press `Enter` (`Shift+Enter` for a newline). The reading column streams tokens with a cancel button in the composer.
3. The right instrument panel shows the route that actually served the reply, the exact model name, tokens per second, time to first token, total latency and token count.
4. The route list on the empty screen and the Models modal show which providers answered, what each returned, and the operator-stated limits.
5. Click **Models** in the rail, or press `Cmd/Ctrl-K` and type `model`, to pick a specific cloud model or a local model.
6. If no cloud route can answer, the error panel states what each route returned and offers **Run built-in model locally**. Nothing runs locally until you click it, except when you already selected a local model.

Keyboard shortcuts:

| Shortcut | Action |
| --- | --- |
| `Cmd/Ctrl-K` | Command palette: switch model, import, Hugging Face browser, settings, theme |
| `Cmd/Ctrl-N` | New thread |
| `Enter` / `Shift+Enter` | Send / newline |
| `Esc` | Close a dialog or the palette |
| `↑` `↓` then `Enter` | Move through palette results |

## How providers and fallback work

Cloud providers sit behind one `Provider` trait in `crates/core/src/providers/mod.rs`:

```rust
#[async_trait]
pub trait Provider: Send + Sync {
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    fn default_model(&self) -> &'static str;
    fn note(&self) -> &'static str; // honest operator-stated limits
    async fn list_models(&self) -> Result<Vec<ModelInfo>, CoreError>;
    async fn chat(&self, model: &str, request: &ChatRequest, tx: mpsc::Sender<StreamEvent>, cancel: CancellationToken) -> Result<(), CoreError>;
}
```

Built-in order for **Auto route**:

1. **Kilo Gateway** — `https://ai-gateway.kilo.ai/api/v1`, default `kilo-auto/free`. Free models only, no key. Kilo states a limit of roughly 200 anonymous requests per hour per IP; availability and upstream logging policies rotate.
2. **OVHcloud AI Endpoints** — `https://oai.endpoints.kepler.ai.cloud.ovh.net/v1`, default `Meta-Llama-3_3-70B-Instruct`. Anonymous EU lane, roughly 2 requests per minute per IP and model; 429s can come early when the shared limit is busy.
3. **AI Horde** — `https://oai.aihorde.net/v1`, default `koboldcpp/Llama-3.2-3B-Instruct`. Volunteer workers with a public queue. The app uses AI Horde's documented public anonymous key `0000000000`; it is a public placeholder, not an account or secret. Anonymous requests get the lowest queue priority. The UI shows queue position and estimated wait while waiting.

The default order is Kilo → OVHcloud → AI Horde. A dead provider can be replaced or reordered in `builtin_providers()` without touching the UI, the local engine or the store.

The runtime (`crates/core/src/runtime.rs`) tries providers in order and records every failed attempt. It only fails over while no visible text has been streamed. If a route has already emitted a delta, an error ends the turn on that route and the failure panel says which route failed. `Queue` events from AI Horde are shown as a queue position, with an offer to switch to the local model. When a specific cloud model is selected, the runtime tries only the provider that owns it; if that provider cannot serve it, the app says so plainly and offers the local fallback.

To add or replace a provider, implement `Provider` and add it to `builtin_providers()`. OpenAI-compatible routes can reuse `providers/openai_compat.rs`.

### Where models come from and where they run

- **Cloud models** are fetched on demand from each provider's `/models` endpoint. Nothing is downloaded to your machine.
- **The built-in local model** is `bartowski/SmolLM2-135M-Instruct-GGUF` / `SmolLM2-135M-Instruct-Q4_K_M.gguf` with the tokenizer from `HuggingFaceTB/SmolLM2-135M-Instruct`. Its weights download on the first local run and stay cached.
- **Imported and HF-browser models** work in both modes. In local mode they run through the same in-process candle engine. In cloud mode, Nitrogen checks the live keyless catalogs for a hosted model with the same name (ignoring the owner and GGUF or quantization suffixes such as `-GGUF` and `-Q4_K_M`) and routes to that hosted copy; local files are never uploaded. If no live provider lists a matching model, the app says so and the model only runs locally.

### Local engine support

- **GGUF:** quantized `llama` and `qwen2` architectures through `candle-transformers`. Other architectures are rejected at load time with a clear message.
- **safetensors:** Llama-family checkpoints with `config.json` (`model_type: "llama"`). Local files need `config.json` and `tokenizer.json` next to the weights (or a tokenizer repo entered in the import dialog). Hugging Face repos with sharded safetensors are supported; a single local shard is not. Weights are memory-mapped as F32, so large F32 checkpoints need a lot of RAM.
- Chat prompts use the tokenizer's `chat_template` from `tokenizer_config.json` when present; otherwise a small built-in template for ChatML, Llama 3 or a generic format is used.
- Local runs use the model's own context window (from GGUF metadata or `config.json`); there is no separate app-side token cap. When a prompt exceeds the model's window, the oldest tokens are dropped and the UI reports that. Memory and speed depend on the model and the machine.

### Honest limits

- **Free routes are shared and can disappear.** Kilo, OVHcloud and AI Horde are third-party services. They can change URLs, models, rate limits, logging policies or access rules at any time. A route marked "unreachable" in the app is dead until fixed or replaced. We do not control these services and do not promise "unlimited" capacity.
- **Queue waits can be long.** AI Horde anonymous priority is the lowest. Nitrogen shows the queue position and estimated wait and lets you switch to local; it does not hide the wait.
- **Local inference is limited by your machine.** CPU is the default. `Cargo.toml` exposes `metal`, `cuda` and `accelerate` features for candle 0.11.1; build with e.g. `cargo build --release -p nitrogen-app --features nitrogen-core/metal`. There is no Vulkan feature in candle 0.11.1, so no Vulkan option is offered. `metal` and `cuda` need supported hardware and toolchains; the code falls back to CPU if the device does not open. CUDA builds need a CUDA toolkit; this repository's CI builds the CPU configuration only.
- **No tokenizer = no local run.** GGUF files do not contain a tokenizer. Nitrogen looks for `tokenizer.json` beside a local file, asks for a tokenizer repo if needed, or uses the repo's tokenizer/base model on Hugging Face. Gated repositories cannot be used because Nitrogen never asks for a token.
- **Hugging Face validation is shallow for remote repos.** For a repo, the app checks metadata, files and tokenizer availability, and checks GGUF architecture only when the weights first load. A remote repo can still fail on first run (unsupported architecture, broken file, etc.).
- **Cloud match is name-based.** The HF browser and imports look for a live provider catalog entry with the same model name after ignoring the owner and common GGUF or quantization suffixes (see `find_cloud_match` and `cloud_match_for_entry` in `crates/core/src/runtime.rs`). This does not compare weights, so a provider's copy may differ in quantization or fine-tuning under the same name. Many models on the Hub are not on any free keyless route; the app says so instead of uploading your file.
- **The localhost endpoint binds to loopback only.** It checks the `Host` header and rejects non-loopback hosts. It has no authentication, by design; anything that can reach `127.0.0.1` on your machine can use it while enabled.
- **No streaming for non-streaming endpoint requests.** `/v1/chat/completions` with `stream: false` waits for the full reply.
- **No app-side limits.** Nitrogen adds no request quota, usage limit, token cap, rate limit, metering, or history truncation to cloud chat, and sends the full conversation on every turn. There is no token-cap setting in the app, saved limits are cleared on load, and desktop chat never sends `max_tokens`; cloud models use their own limit. It never switches away from a cloud model mid-answer. The limits listed above belong to the third-party providers and your own hardware; the providers' rate limits, queues and context windows still apply.
- **Agent mode needs a cloud model that supports tool calling.** Free routes vary in tool-calling support and reliability; a route that ignores tools or returns malformed calls can fail the turn. Agent mode buffers each round, so replies are not streamed token by token. Workspace tools are limited to the chosen folder; writes are off by default. Nitrogen's own app data folder is always blocked from workspace tools, even if it sits inside the workspace. Intermediate tool messages are not persisted in chat history. The agent has no app-side cap on tool rounds, tool calls, delegations, file size, skill text, or Composio output; cloud providers still have their own context and output limits. The self-awareness prompt and repeated-call reminder ask the model to stop when it has enough, but they are not a guarantee: a model can still loop or over-delegate until you press Stop.
- **Workforce mode multiplies model calls on the same route.** Every delegation runs another model conversation on your selected provider and model. More roles and longer tasks mean more tokens, more latency and more exposure of task text and tool results to that provider. Workers share the lead's workspace and permissions, so an enabled role can read files, write files when allowed, or run allowed Composio actions. Roles are prompt instructions, not sandboxes or separate accounts.
- **Composio is optional and third-party.** You need your own Composio account and API key, and each toolkit must be connected in Composio. Nitrogen does not bundle a key, does not control Composio's catalog, pricing, limits or uptime, and only offers tools from toolkits you enable. Tool slugs and schemas come from Composio; the agent can still be misled by prompt injection in content it reads. External actions are off by default: only tools whose slugs look read-only (get, list, search, fetch and similar) can run until you turn on **Allow external actions** in Agent settings. That check is a name heuristic, not a guarantee from Composio, so review connected accounts and enabled toolkits.
- **Linux arm64 needs FP16.** The arm64 `.deb` is compiled with the `fp16` target feature because candle's `gemm-common` requires it (see `.cargo/config.toml`). It runs on ARMv8.2+ CPUs such as Raspberry Pi 5, Graviton, or recent Snapdragon chips, and may crash with an illegal instruction on older ARMv8.0 boards such as Raspberry Pi 4. Use the amd64 build on x86_64 machines.
- **Ad-hoc signed macOS builds.** The macOS app bundle is ad-hoc signed so macOS accepts its signature, but it is not notarized with an Apple Developer ID. The first launch still needs approval in System Settings → Privacy & Security. The Windows and Linux installers are unsigned. To use a Developer ID instead, add Apple signing and notarization environment variables to the release workflow (`APPLE_SIGNING_IDENTITY`, `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, and the notarization credentials from Tauri's macOS signing docs); Tauri uses them in place of the ad-hoc identity.

## Agent mode, skills and integrations

Agent mode is a cloud-model tool loop. The model runs on the selected cloud route (Auto route or a pinned cloud model); tools execute locally in the app or through Composio. Local models cannot run agent tools: turning Agent on while a local target is selected is blocked, and switching to a local target turns Agent off. If an agent request reaches the core with a local target, it is rejected before any local weights are resolved or downloaded. Agent mode never downloads a model.

### Workspace tools

Set a workspace folder in **Agent** in the top bar. The folder must already exist. Tools offered to the model:

- `list_files` — list all files and folders inside the workspace.
- `read_file` — read a UTF-8 text file inside the workspace. Returns the whole file, or the range selected by `start_line`/`end_line` (1-based).
- `write_file` — create or overwrite a UTF-8 file inside the workspace. **Off by default**; only offered and allowed when **Allow file writes** is on. Parent folders must already exist.

Paths must be relative to the workspace. Absolute paths, `..` components and symlinks that resolve outside the workspace are refused. Nitrogen's own app data folder (which holds chats, settings, skills and `composio.key`) is always refused, and a workspace inside it is rejected. Writes overwrite existing files without a backup. The workspace folder path is stored in `settings.json`; tool results are sent back to the cloud model.

The agent loop runs model and tool rounds until the model answers or the user stops it. The prompt asks the model to be aware of its own loop: know what result it expects before a tool call, check whether each result answered the question, avoid repeated calls with the same arguments, change approach after repeated failures, and answer once it has enough. When a model repeats the exact same tool call with the same arguments as the previous step, the tool result also gets a self-check reminder to change approach or answer with what it has. There is no fixed round limit in the app. Tool steps are saved with the reply in `meta.tool_steps`; intermediate assistant tool-call and tool-result messages are not kept in chat history. Agent replies are buffered per round, so the final answer appears after the tool rounds finish instead of streaming token by token.

### Workforce mode

In **Agent → Agent mode**, pick **Individual** (the standard one agent) or **Workforce**. Workforce keeps the same selected cloud route and model for every role; it does not pick a second model, download weights, or route some roles to a local model. Local targets still turn Agent mode off.

The three built-in roles are `researcher` (find facts and report evidence), `builder` (make and check workspace changes) and `reviewer` (check work for bugs and security gaps). Built-in roles cannot be deleted. Custom roles are created and deleted in **Workforce roles**, stored in `settings.json` on this computer, and can be disabled by removing them or using Individual mode instead. Roles only change instructions: every role gets the same workspace, file-write and Composio permissions as the lead agent.

In Workforce mode the lead agent gets one extra tool, `delegate_task(role, task)`. The lead can delegate as many tasks as it decides it needs. Each subagent starts a fresh conversation with the role prompt, shared tool and security rules, and only the task text the lead gave it; the chat history is not sent unless the lead includes it in that task. Workers get the normal workspace and Composio tools, cannot call `delegate_task`, cannot talk to the user directly, and end by returning a report to the lead model. The lead receives that report as the `delegate_task` tool result. Workers can also call `ask_lead(question)` during a task to ask the lead model a question or request a decision; the lead model answers with the same selected model in a single tool-free reply, the answer returns to the worker as a tool result, and the worker continues. A worker can still put a question for the lead model in its final report, and the lead can delegate again with the answer or do the step itself. Worker tool steps appear in the reply metadata with the role name (for example `Researcher: read_file` or `Researcher: ask_lead`), the lead's delegation step comes first, and worker token use is added to the reply's totals. Stopping a run cancels the lead and any active subagent. Worker reports can be wrong or overconfident; the lead is told to stay responsible for the final answer and check important reports when it can. Only use Workforce mode when you trust the enabled roles and model, because workers can read or change anything the lead is allowed to touch. Role names and focus are shown to the lead prompt; custom values are cleaned to single-line text without control characters, and role instructions are cleaned before saving.

### Skills

Skills live in `<app-data>/skills/<id>/SKILL.md` with YAML frontmatter (`name`, `description`) and markdown instructions. Three bundled starter skills (`builtin-code-review`, `builtin-document-summary`, `builtin-release-notes`) are seeded once when the skills folder is first created; they can be disabled but not deleted. Custom skills are created and deleted in **Skills** in the top bar. Enabled skill instructions are added to the agent system prompt. Skills are instructions only: they do not run code, download models or add tools. Only enable skills you trust, because their text becomes part of the model's instructions.

### Composio integrations

Integrations use [Composio](https://composio.dev) REST API v3.1 with **your own** Composio project API key. Nitrogen does not include a key or a Composio account. In **Integrations** in the top bar you can:

- save a key (it is checked with Composio before saving, stored in `<app-data>/composio.key` with `0600` permissions on Unix, and never returned to the UI or logged);
- turn Composio on or off for agent mode;
- search the toolkit catalog and enable the toolkits the agent may use;
- view connected accounts for this app's generated user id (stored in `integrations.json`);
- create a Composio connect link for a toolkit and open it in your browser. Nitrogen only opens `https://` links on `composio.dev` or `*.composio.dev`.

The agent gets two meta-tools: `composio_search_tools` and `composio_execute_tool`. Search results include each tool's input schema and a read-only hint. Execution is refused unless the tool slug belongs to a toolkit you enabled. By default, tools that do not look read-only are also refused; turn on **Allow external actions** in Agent settings to allow them. This is a conservative slug-name heuristic, not a permission system from Composio, so review connected accounts and enabled toolkits. Composio is a third-party service with its own account, pricing, rate limits and logging rules; tool calls and connected accounts go through Composio with your key. Tool results are sent back to the cloud model, so content the agent reads can influence later tool calls. Review external side effects; the system prompt asks the agent to confirm destructive actions unless you already requested them.

## Hugging Face browser

Open **Models** in the rail or the command palette (`Cmd/Ctrl-K` → `huggingface`). Search the entire live public Hub catalog with no token: no text-generation-only filter is applied, the optional `GGUF only` checkbox is off by default, and results page through the live API with **Load more**. The **Refresh** button in the search bar reloads the live results for the current query and filter. Select a repo to inspect:

- downloads, likes, tags, gated status, GGUF and safetensors file lists;
- whether a live keyless cloud route serves it;
- whether it can run locally in-process.

Actions: **Use on &lt;provider&gt;** selects the cloud route; **Run locally in-process** registers the repo and selects it; if no tokenizer was found, **Import with a tokenizer…** opens the import dialog with the repo prefilled. Gated repos cannot be downloaded or run locally, but still show a cloud match when a live provider hosts the model.

## Import guide

Open the import dialog from the rail (**Import model…**), the command palette, or drag a `.gguf` / `.safetensors` file onto the window.

Fields:

- **Name** — any name not already used. The registry id and disk folder use a safe generated id.
- **Source** — a local file path (absolute or `~/...`) or a public Hugging Face repo id `owner/name`.
- **Tokenizer repo or local tokenizer.json** — optional. Needed when a local GGUF has no `tokenizer.json` next to it, or when a repo does not include or inherit one.

What validation does:

- Local `.gguf`: reads the GGUF header and metadata; checks that the architecture is supported (`llama` or `qwen2`); counts tensors. No weights are copied; the registry points at the file. Deleting the original file breaks the model.
- Local `.safetensors`: reads the safetensors header, requires `config.json` in the same folder with `model_type: "llama"`, and checks tensor count. Single-file only.
- Hugging Face repo: reads repo metadata and file tree; refuses gated repos; picks a GGUF file (prefers Q4_K_M when present) or collects the safetensors shards; checks `config.json` and the tokenizer. **Weights are not downloaded at import time.** They download on the first local message and are cached in the app-data folder.

After registration: in local mode the new model is selected immediately. In cloud or Auto mode, Nitrogen checks the live catalogs for a matching hosted model and selects that cloud route if one exists. If none exists, the current cloud mode stays selected and the app tells you the model is local-only; choose it under Local to run it on this machine.

Removing an imported model from the rail deletes its registry entry and cached weights. A local file that you imported by path is not deleted.

The bundled built-in model appears as read-only (`built-in`); it cannot be removed.

## Localhost OpenAI-compatible endpoint

Enable it in the instrument panel's **Localhost endpoint** section or in Settings. It listens only on `127.0.0.1`, default port `11435` (configurable), and requires no key.

```sh
curl http://127.0.0.1:11435/v1/models

curl http://127.0.0.1:11435/v1/chat/completions \
  -H 'Content-Type: application/json' \
  -d '{
    "model": "nitrogen-auto",
    "messages": [{"role": "user", "content": "Say hello in five words."}],
    "stream": true
  }'
```

Supported `model` values:

- `nitrogen-auto` (or omitted) — the automatic cloud order;
- a provider model id listed by `/v1/models` (for example `kilo-auto/free`, `Meta-Llama-3_3-70B-Instruct`);
- the id or name of an imported model — routed to a matching hosted cloud model when one exists, otherwise the endpoint returns an error that names `local:<registry id>`;
- `local` — the built-in local model;
- `local:<registry id>` — an imported model.

Streaming uses server-sent events (`stream: true`), including a final usage chunk when the provider reports usage and `[DONE]`. Errors follow the OpenAI error object shape with an HTTP status. Sampling accepts `temperature`, `top_p`, `max_tokens` or `max_completion_tokens`. If you omit `max_tokens`, Nitrogen sends no output cap and the model uses its own limit; an explicit value here applies only to that endpoint request. The desktop app itself has no token-cap setting and always omits `max_tokens`. Nitrogen adds no request quota, rate limit or history truncation for cloud chat; the full conversation is sent on every turn. Provider rate limits, queues and context windows still apply.

## Data and privacy

Everything is stored as plain JSON in your OS app-data folder (`dev.Nitrogen.NitrogenLLM`; the exact path is in Settings):

```
settings.json
models.json
chats/<chat-id>.json
skills/<skill-id>/SKILL.md
composio.key            (only if you save a Composio key; 0600 on Unix)
integrations.json       (generated Composio user id)
models/<model-id>/weights/...
models/<model-id>/tokenizer/...
```

- No Nitrogen accounts, telemetry, analytics, metering, quotas or paywalls exist in this codebase. The only anonymous placeholder is AI Horde's public `0000000000` string. If you use Composio integrations, your own Composio API key is stored locally in `composio.key` and sent only to `backend.composio.dev`; it is never returned to the UI or written to logs.
- Your prompts go directly from this app to the cloud provider that serves the reply (Kilo Gateway, OVHcloud or AI Horde). Their logging and retention rules are their own; Kilo's free routes may route to upstreams that log prompts, and AI Horde uses volunteer workers. The app shows each provider's note before and during use. Local models never send prompts over the network after weights and tokenizer files are downloaded.
- Hugging Face requests use the public Hub API without a token. Composio requests go to `https://backend.composio.dev/api/v3.1` with your key when you enable integrations; Composio's own privacy terms apply.
- The download page at https://nitrogen-llm.vercel.app is static. It has no backend and sets no cookies. Prompts never pass through Vercel: the desktop app sends them directly to the cloud provider that serves the reply, or keeps them on your machine for local runs.

## Repository layout

```
crates/types   shared serde types used by core and the WASM UI
crates/core    providers, HF client, registry, store, candle local engine, agent loop, skills, Composio client, OpenAI-compatible server
crates/app     Tauri 2 shell and commands
crates/app/ui  Leptos 0.8 frontend, styles, fonts, bridge.js
site           Vercel static download page: installers, sizes, SHA-256 checksums, no backend
scripts        icon generator
DESIGN.md      design tokens and rationale
```

## Development notes

- `crates/app/build.rs` runs Trunk for the UI. It uses `target/ui-build` as Trunk's target directory so Trunk does not deadlock on the workspace target lock. Set `NITROGEN_SKIP_UI_BUILD=1` to reuse an existing `crates/app/ui/dist` (for example after running `trunk build --release` in `crates/app/ui`).
- The HTTP client is `reqwest` with rustls. Network timeouts: 15 s connect, 75 s to response headers, 180 s idle between stream chunks.
- Provider tests use local axum mock servers; runtime and agent tests inject fake providers through `Nitrogen::with_providers`; the local smoke test is `#[ignore]` because it downloads the built-in weights.

## License

MIT for the code. Bundled fonts are SIL Open Font License 1.1 (see `crates/app/ui/public/fonts/`).
