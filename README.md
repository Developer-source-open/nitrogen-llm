# Nitrogen LLM

A chat app written in Rust for **Hugging Face models**, **other imported providers**, and **your own imported local models**. Open the window and type. No account, no install of Python/Ollama/llama.cpp, and no quota or meter in our code. Agent mode is always on for cloud models: a cloud model can use tools on your computer inside a workspace you choose, plus reusable skills and optional Composio integrations with your own key. Workforce mode lets the same chosen model act as a lead and as role subagents. Local models run plain chat without tools.

Nitrogen sends cloud chat through **Nitrogen Cloud** (`https://nitrogen-cloud.vercel.app/v1`), a small gateway deployed from `cloud/` on Vercel. The gateway has four routes: **Hugging Face Inference Providers** (via `https://router.huggingface.co/v1`, with a Hugging Face token), a **free Hugging Face Spaces quota** route (`openai/gpt-oss-20b` on a public community Space with the caller's free Hugging Face login quota), **imported providers** chosen from a fixed server-side allowlist (OpenRouter, Groq, Google Gemini, Together, DeepSeek, Mistral, xAI, OpenAI, Fireworks, and the free Pollinations tier), and a **pool** of Nitrogen apps on a key-protected gateway that share their self-imported local models as `local:<name>`. Hugging Face Inference Providers uses your Hugging Face token: the desktop app sends it in an `x-hf-token` header when it finds `HF_TOKEN` or `HUGGINGFACE_HUB_TOKEN` in its environment, or the token saved by `hf auth login`; the server can also hold `HF_TOKEN` itself. Free Hugging Face accounts get no Inference Providers credits, so the free Space route exists for that case. A Hugging Face repo that Hugging Face Inference Providers does not serve still cannot run on Vercel, because Nitrogen owns no GPUs and Nitrogen Cloud does not store model files; run a supported model in-process on your own machine with [candle](https://github.com/huggingface/candle), or import it and share it from a pool host that is online so the pool host runs your own file. The local engine is compiled into the app; weights download on demand and stay in your app-data folder.

The whole codebase is Rust: [Tauri 2](https://tauri.app) shell, [Leptos 0.8](https://leptos.dev) WASM UI, and a shared core crate.

## What it does

- **Four cloud routes.** In cloud mode, Hugging Face models and Hugging Face repo ids go to Nitrogen Cloud, which forwards them to Hugging Face Inference Providers. When that backend has no credits or is not configured, the Auto route uses the free Hugging Face Spaces quota route (`hfspace:gpt-oss-20b` on a public community Space, using your free Hugging Face account daily quota; agent tools are not available on that route). **Import providers…** in the command palette or **Settings → Providers** imports other providers with your own API key, or Pollinations for free with no key; their models appear as `imported:<preset>:<upstream>` and route through Nitrogen Cloud. Imported models join the models list like other models. Each imported model row has **Cloud** and **Local** buttons: **Cloud** goes through Nitrogen Cloud (a pool host that shares this model runs your shared file; without one, a hosted Hugging Face model with the same name runs instead; a Hugging Face repo id is sent to Hugging Face Inference Providers; your file is never uploaded; pool hosts are used only on a key-protected gateway), and **Local** runs it in-process with candle (plain chat without agent tools).
- **Agent mode, always on.** There is no Agent toggle and no Agent button in the top bar. A cloud model can call tools that run on this computer inside a workspace folder you choose: list files, read files, and (only when you allow it) write files. It can also use enabled skills and Composio integration tools (read-only tools by default; external actions need a separate opt-in). Local targets run plain chat without tools, and no model is downloaded by the agent loop. Agent settings stay reachable from **Settings → Agent → Agent settings…** and the command palette.
- **Workforce mode (same model, different roles).** In Agent settings, choose **Individual** for one agent or **Workforce** to let the same selected cloud model act as a lead and as role subagents. Three starter roles are built in (Researcher, Builder, Reviewer); add custom roles in **Workforce roles**. The lead can call `delegate_task` to give a role a focused task. Each subagent starts fresh with its role instructions, uses the same model and tool permissions, and reports back to the lead model, which writes the final answer. Subagents cannot delegate again. No second model is downloaded or selected.
- **Skills.** SKILL.md-compatible instruction sets stored in your app data folder. Three starter skills are bundled; you can create, enable, disable and delete custom skills. Enabled skills are added to the agent system prompt.
- **Composio integrations (bring your own key).** Add your own Composio API key in Integrations, browse toolkits, enable the ones the agent may use, and connect accounts through Composio's connect links. The key is stored only on this computer.
- **Imported provider keys stay local.** Keys entered in Settings → Providers are stored only in `providers.json` in your app-data folder with owner-only permissions on Unix, are never sent back to the UI or logs, and are sent only to Nitrogen Cloud per request in the `x-nitrogen-provider` header. The gateway accepts only its fixed provider presets; it never accepts a client-supplied base URL.
- **Live status.** Provider, exact model, tokens per second, latency to first token, final latency and token counts are shown as they happen. Limits stated by Hugging Face and other providers are shown in the UI as operator limits, not hidden.
- **One models list for Hugging Face, imported providers and your models.** The model picker (rail **Browse all cloud models…**, the model button in the top bar, or `Cmd/Ctrl-K`) shows the live public Hugging Face catalog, the free Space route, imported provider catalogs and your imported models in one list. Imported models appear under **Your models** in the picker and in the rail under **Your models · cloud or local**, each with **Cloud** and **Local** buttons, so you pick one directly like any other model: **Cloud** routes through Nitrogen Cloud and **Local** runs the file in-process with candle. The active mode is highlighted. With an empty search the Hugging Face catalog comes first; when you type, matching models move to the top and Hugging Face results follow. After an import the search box holds the model name, so the new row is at the top. Typing searches Hugging Face without a token; **GGUF only** and **Load more** narrow or extend the results. Select any repo to see its files, tags and its cloud mode route in the same panel. Embedding and other non-chat repos are marked **not chat** and have no chat action. **Use on Nitrogen Cloud** sends a chat-capable repo id to the gateway, which asks Hugging Face Inference Providers to run it; **Run locally in-process** appears in Local mode.
- **Model import.** Register a `.gguf` or `.safetensors` file from disk, or a public Hugging Face repo id, under a name. Local files are validated (GGUF header/metadata or safetensors header + `config.json`) before registration. Drag a file onto the window to start an import. After validation the model joins the models list like other models, and Nitrogen opens the models list with the model name in the search box and the new row at the top. Each imported model row has **Cloud** and **Local** buttons. **Cloud** routes through Nitrogen Cloud when a matching route exists: a pool host that shares this model (`local:<name>` or the entry id), a hosted Hugging Face model with the same name, or the Hugging Face repo id the model was imported from. When Nitrogen Cloud has no route for the model yet, **Local** still runs it on this machine. For a local file a pool match is preferred: the pool host runs the shared model file (your own file when this app is the host and shares it, or another host's shared copy with the same name); only without a pool match does a hosted route run the hosted model, not your file. Pool hosts are used only on a gateway with `NITROGEN_CLOUD_KEY` set. Your file is not uploaded to Nitrogen Cloud, and Nitrogen Cloud does not run model weights itself.
- **Local fallback that you choose.** When a cloud request fails, Nitrogen says so and offers to run a small built-in model locally (SmolLM2-135M-Instruct, GGUF, about 105 MB). It never switches silently.
- **Candle in-process engine.** CPU by default. Optional Cargo features: `metal`, `cuda`, `accelerate`. See [Honest limits](#honest-limits).
- **Optional localhost endpoint and pool sharing.** An OpenAI-compatible server on `127.0.0.1` (default port `11435`, off until you enable it) with `/v1/models` and `/v1/chat/completions`, streaming and non-streaming. Set `NITROGEN_SERVER_KEY` in the app environment, or put the key in a `server.key` file in the app data folder (one line, 16–256 visible ASCII characters; the app does not create it, so create it with owner-only permissions, for example `0600`), to require `Authorization: Bearer <key>`. Imported models are listed as `local:<name>` (the readable model name; `local:<id>` still resolves), so another Nitrogen app or the gateway can run them through the pool.
- **Plain files.** Chats, settings and the model registry are JSON files in your OS app-data folder. Settings shows the exact path. No database. No telemetry.
- **UI.** A terminal interface with the OpenCode look: OpenMono for UI, labels and code and Inter for reading text (both bundles under the SIL OFL), the OpenCode grey scale and link blue, hairline borders, small radii. Left rail for sessions and models, document-style reading column with a `>` composer, right session panel for route, context readouts and sampling controls. `Cmd/Ctrl-K` opens the command palette.

## Install

Current release: **0.10.0** (macOS installers on the download page; Windows and Linux installers are from 0.5.0 until the next tagged release build runs). Prebuilt installers for tagged releases are built by `.github/workflows/release.yml` and published on the download page at **https://nitrogen-llm.vercel.app** and on the GitHub Releases page:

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
cd cloud && npm test
```

This runs the shared types, core provider/runtime/endpoint/import tests and the gateway tests. The local built-in model smoke test downloads about 105 MB and is ignored by default:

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
3. The right instrument panel shows the route that served the reply, the exact model name, tokens per second, time to first token, total latency and token count.
4. Cloud chat needs a Hugging Face token on this computer (`HF_TOKEN`, `HUGGINGFACE_HUB_TOKEN`, or `hf auth login`) for Hugging Face Inference Providers. With a free Hugging Face token and no credits, pick **Hugging Face Spaces (free quota)** or use Auto, which falls back to that free route after a 402. For an imported provider, open **Settings → Providers** and paste its API key, or import Pollinations free with no key.
5. Click **Models** in the rail, or press `Cmd/Ctrl-K` and type `model`, to pick a Hugging Face model, a free Space route, an imported model, or a local model.
6. If a cloud request fails, the error panel states what happened and offers **Run built-in model locally**. Nothing runs locally until you click it, except when you already selected a local model.

Keyboard shortcuts:

| Shortcut | Action |
| --- | --- |
| `Cmd/Ctrl-K` | Command palette: switch model, import, settings, agent settings, theme |
| `Cmd/Ctrl-N` | New session |
| `Enter` / `Shift+Enter` | Send / newline |
| `Esc` | Close a dialog or the palette |
| `↑` `↓` then `Enter` | Move through palette results |

## How providers and fallback work

There is one built-in provider, `nitrogen-cloud`, behind the `Provider` trait in `crates/core/src/providers/mod.rs`:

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

**Auto route** selects `nitrogen-cloud` with `nitrogen-auto`. The app sends `nitrogen-auto` and the gateway tries Hugging Face Inference Providers first, then pool models, then the free Hugging Face Spaces route as a last resort. Any other model name, including any Hugging Face repo id, is sent as-is to the gateway, which forwards it to Hugging Face Inference Providers. Imported models use the `imported:<preset>:<upstream>` form and are sent with the `x-nitrogen-provider` header; the gateway looks up the preset in its fixed allowlist. The free Space route uses `hfspace:gpt-oss-20b`. Model names are never rewritten beyond those prefixes. A name prefixed `local:` selects a local model for `/v1` requests; Nitrogen Cloud routes a `local:<name>` id only to pool hosts that serve it, never to a hosted model with the same name, and only when the gateway has `NITROGEN_CLOUD_KEY` set.

The app adds the `x-hf-token` header when it finds a Hugging Face token in `HF_TOKEN`, `HUGGINGFACE_HUB_TOKEN`, `$HF_HOME/token` or `~/.cache/huggingface/token`. The header goes only to Nitrogen Cloud. Imported provider requests do not carry the Hugging Face token; they carry only the selected provider's preset and key. Set `NITROGEN_CLOUD_URL` or `NITROGEN_CLOUD_KEY` in the app environment to use another deployment or a key-protected gateway, or put the key in a `cloud.key` file in the app data folder (one line, 16–256 visible ASCII characters; the environment variable wins).

### Nitrogen Cloud server

`cloud/` is a dependency-free Node ESM app deployed at **https://nitrogen-cloud.vercel.app** (`/health`, `/v1/models`, `/v1/chat/completions`). It has no model weights of its own and version 2.2.0 supports four backend kinds:

- **Hugging Face Inference Providers** (`https://router.huggingface.co/v1`). Uses `HF_TOKEN` or `HUGGINGFACE_HUB_TOKEN` from the server environment, or the `x-hf-token` header sent by the app. `GET /v1/models` is public and lists the live Hugging Face catalog; `POST /v1/chat/completions` forwards to Hugging Face. Without a token the gateway returns a clear 503 `backend_not_configured` error with setup steps. A malformed `x-hf-token` returns 400 `invalid_hf_token`. A Hugging Face 401 is reported without echoing the token. Embedding and other non-chat models are rejected with 400 `model_not_chat`. Free Hugging Face accounts get no Inference Providers credits (HTTP 402 from Hugging Face), so use the free Space route or an imported provider instead.
- **Free Hugging Face Spaces quota** (`https://merterbak-gpt-oss-20b-demo.hf.space`, `hfspace:gpt-oss-20b`). Calls the public community-hosted Gradio Space for `openai/gpt-oss-20b` on ZeroGPU, forwarding the caller's Hugging Face token through `X-HF-Authorization` (or using anonymous access, which has a smaller shared quota). Free accounts get a small daily GPU quota (Reset 24 hours after first use). The Space is community-hosted, not an official Hugging Face endpoint, and supports plain chat only, not agent tool calls. This route shortens input to about 8,000 characters, keeps the last 12 history messages, and caps replies at 512 tokens unless `max_tokens` asks for up to 2,048. Its reasoning block is stripped before the answer is returned in OpenAI JSON or SSE form.
- **Imported providers.** The app sends `x-nitrogen-provider: {"preset":"<id>","apiKey":"..."}` with each request. The preset must be one of the fixed server-side entries: `openrouter`, `groq`, `gemini`, `together`, `deepseek`, `mistral`, `xai`, `openai`, `fireworks`, `pollinations`. The gateway never accepts a base URL from the client, never writes the key to logs, and redacts any key echoed in an upstream error. `GET /v1/models` with a provider header returns the preset catalog merged with the Hugging Face catalog and `hfspace:gpt-oss-20b`; imported catalogs are built per request and never cached across keys. Model ids use the `imported:<preset>:<upstream>` form. Pollinations needs no key and defaults to `openai-fast` (about 100 replies/day per IP, one at a time).
- **Pool.** Other Nitrogen apps that expose their imported local models as `local:<name>` over an OpenAI-compatible `/v1` endpoint. Pool backends are used only when the gateway has `NITROGEN_CLOUD_KEY` set, so every gateway request needs `Authorization: Bearer <key>` and anonymous internet callers cannot spend a pool host's compute; a keyless gateway never lists or calls pool hosts. Set `NITROGEN_CLOUD_POOL_URLS` to a comma-separated list of the pool hosts' OpenAI-compatible base URLs, each ending in `/v1` (for example `https://<public-host>/v1`; the gateway calls `/models?local=1` and `/chat/completions` under that base), and optionally `NITROGEN_CLOUD_POOL_KEY` (sent as a bearer token to the pool). The legacy `NITROGEN_CLOUD_RUNNER_URL` name is still accepted. A pool URL must be reachable from the Vercel function, so a Nitrogen app on a home machine needs a public tunnel or reverse proxy. Pool models appear in `/v1/models` as `local:<name>`, and a `local:<name>` request routes only to pool entries, never to a hosted model with the same name. The gateway fetches a pool catalog from `/v1/models?local=1`; a Nitrogen 0.10.0+ pool host answers that request with its local models only and does not call its cloud catalog, so the fetch does not recurse through the gateway (older hosts ignore the flag and can recurse until the catalog timeout). A pool route runs the shared model file on the pool host; the file is not uploaded to Nitrogen Cloud.

When no backend is configured at all, chat returns 503 `no_backend` with setup instructions. The app matches a self-imported file to a cloud route by name (owner, case, punctuation, GGUF/quantization labels, iMatrix tags such as `i1`, and `instruct`/`chat`/`it` suffixes are ignored) and by its own entry id. A pool match (`local:<name>` in the gateway catalog) is preferred and runs the shared model file on the pool host; only when no pool matches does a hosted Hugging Face match run (the hosted model, not your file). Hugging Face repo ids are sent unchanged to the gateway.

Other server env vars: `NITROGEN_CLOUD_KEY` gates `/v1/models` and `/v1/chat/completions` with `Authorization: Bearer` (the app reads the same name, or a `cloud.key` file in its app data folder; pool backends load only when this key is set); `NITROGEN_CLOUD_HF_MODEL` sets the model for `nitrogen-auto`; `NITROGEN_CLOUD_HF_URL` overrides the Hugging Face router base URL; `NITROGEN_CLOUD_PORT`/`PORT` set the local port; `NITROGEN_CLOUD_ALLOWED_ORIGINS` optionally replaces the CORS allowlist. CORS allows `x-hf-token` and `x-nitrogen-provider`, and sends CORS headers only to the Nitrogen download site and Tauri app origins (or the configured allowlist), not to arbitrary websites. Vercel `maxDuration` is set to 300 seconds for the gateway function. The gateway adds no output token cap: a missing, zero or negative `max_tokens`/`max_completion_tokens` is treated as "no limit", and positive values pass through so the model's own maximum applies. The gateway does not upload or read local files, never logs or stores prompt bodies, and caps request bodies at 4 MiB. Vercel's platform, Hugging Face and any pool host still have their own request logging and retention rules.

Local run and tests:

```sh
cd cloud
npm test                 # node --test, mock upstreams, no network
npm start                # http://127.0.0.1:8787 by default (override with NITROGEN_CLOUD_PORT)
```

Deploying updates: deploy the `cloud/` directory as a Vercel project. No build step or dependencies are required (`vercel.json` rewrites all routes to `api/index.js`).

### Where models come from and where they run

- **Cloud models** are fetched on demand from Nitrogen Cloud's `/v1/models` endpoint, which lists the live Hugging Face catalog, `hfspace:gpt-oss-20b`, and pool models; when the app has imported providers, it sends them in the provider header and the gateway also returns their catalogs as `imported:<preset>:<upstream>`. Nothing is downloaded to your machine.
- **Imported and local models** run through the in-process candle engine when you choose **Local** on their row. When you choose **Cloud**, the request goes to Nitrogen Cloud. For an imported local file it routes to a pool host that shares this model (`local:<name>`; the pool host runs its shared model file, which is your own import when this app is the host) when one exists, and otherwise to a hosted Hugging Face model with the same name (that runs the hosted copy, not your file). An imported Hugging Face repo id goes to Hugging Face Inference Providers. Your file is never uploaded to Nitrogen Cloud. Embedding and other non-chat repos get a 400 `model_not_chat` error, because they cannot write chat replies. Pool hosts are used only on a key-protected gateway.
- **The built-in local model** is `bartowski/SmolLM2-135M-Instruct-GGUF` / `SmolLM2-135M-Instruct-Q4_K_M.gguf` with the tokenizer from `HuggingFaceTB/SmolLM2-135M-Instruct`. Its weights download on the first local run and stay cached.

### Local engine support

- **GGUF:** quantized `llama` and `qwen2` architectures through `candle-transformers`. Other architectures are rejected at load time with a clear message.
- **safetensors:** Llama-family checkpoints with `config.json` (`model_type: "llama"`). Local files need `config.json` and `tokenizer.json` next to the weights (or a tokenizer repo entered in the import dialog). Hugging Face repos with sharded safetensors are supported; a single local shard is not. Weights are memory-mapped as F32, so large F32 checkpoints need a lot of RAM.
- Chat prompts use the tokenizer's `chat_template` from `tokenizer_config.json` when present; otherwise a small built-in template for ChatML, Llama 3 or a generic format is used.
- Local runs use the model's own context window (from GGUF metadata or `config.json`); there is no separate app-side token cap. When a prompt exceeds the model's window, the oldest tokens are dropped and the UI reports that. Memory and speed depend on the model and the machine.

### Honest limits

- **There is no unlimited free compute.** Hugging Face Inference Providers sets rate limits and uses your Hugging Face account and credits; free accounts get no inference credits. The free Hugging Face Spaces route uses a community-hosted public Space on ZeroGPU: free accounts get a small daily quota (anonymous access gets a smaller shared quota), the Space can be busy or removed by its owner, and prompts go to that Space and Hugging Face. Pollinations' free tier allows about 100 replies a day per IP, one at a time. Imported providers set their own limits and bills. A pool model runs on whatever machine hosts that Nitrogen app, and is available only while that host is online and reachable. We do not control these services and do not promise "unlimited" capacity.
- **Hugging Face chat needs a token, and only served models work.** Put a token in `HF_TOKEN` / `HUGGINGFACE_HUB_TOKEN` on this computer or use `hf auth login`, or set `HF_TOKEN` on the gateway. An arbitrary Hugging Face fine-tune (for example `AtomicChat/Qwen4-35B-A3B-Uncensored-GGUF`) runs only if Hugging Face Inference Providers serves it; otherwise the gateway reports Hugging Face's error. The free Space route runs only `openai/gpt-oss-20b`. Nitrogen owns no GPUs and Nitrogen Cloud does not store model files, so an arbitrary repository cannot run on Vercel itself. Run a supported model in Local mode, or import it and share it from a pool host on a key-protected gateway to run your own file in cloud mode.
- **Imported provider keys are stored on your computer.** They live in `providers.json` in your app-data folder with owner-only permissions on Unix, but the desktop app has no OS keychain integration, so anyone who can read your user account's files can read them. Model catalogs for imported providers depend on the provider's API and key. Only presets in the gateway allowlist work; custom OpenAI-compatible base URLs are not accepted.
- **Pool models need a separate host.** Nitrogen Cloud does not host inference and Vercel cannot run GGUF or safetensors weights. Running your own imported file in cloud mode needs a pool host: a Nitrogen app that shares its imported models and is reachable from the Vercel function, such as an always-on machine you control or your own computer behind a public tunnel or reverse proxy. Set a server key on that app (`NITROGEN_SERVER_KEY`, or a `server.key` file in its app data folder, 16–256 visible ASCII characters) and add its public base URL (ending in `/v1`) and key to `NITROGEN_CLOUD_POOL_URLS` and `NITROGEN_CLOUD_POOL_KEY` on the gateway; the gateway must also have `NITROGEN_CLOUD_KEY` set, and the app must send that key (`NITROGEN_CLOUD_KEY` or a `cloud.key` file in its app data folder) because pool backends are disabled on a keyless gateway. The pool host must run Nitrogen 0.10.0 or later so it honors the `/v1/models?local=1` pool catalog request. The pool host runs the model file on its own hardware and must be online; your file is not uploaded to Nitrogen Cloud. While the endpoint is on, closing the app window only hides it so the endpoint keeps serving; quit the app (Cmd+Q or the app menu) to stop the pool host. Without a pool host, an imported file runs only with **Local**.
- **Local inference is limited by your machine.** CPU is the default. `Cargo.toml` exposes `metal`, `cuda` and `accelerate` features for candle 0.11.1; build with e.g. `cargo build --release -p nitrogen-app --features nitrogen-core/metal`. There is no Vulkan feature in candle 0.11.1, so no Vulkan option is offered. `metal` and `cuda` need supported hardware and toolchains; the code falls back to CPU if the device does not open. CUDA builds need a CUDA toolkit; this repository's CI builds the CPU configuration only.
- **No tokenizer = no local run.** GGUF files do not contain a tokenizer. Nitrogen looks for `tokenizer.json` beside a local file, asks for a tokenizer repo if needed, or uses the repo's tokenizer/base model on Hugging Face. Gated repositories cannot be downloaded for local runs because the app sends no token to the Hugging Face Hub.
- **Hugging Face validation is shallow for remote repos.** For a repo, the app checks metadata, files and tokenizer availability, and checks GGUF architecture only when the weights first load. A remote repo can still fail on first run (unsupported architecture, broken file, etc.).
- **Nitrogen Cloud runs on a Vercel Hobby function.** Vercel limits function duration (300 s here), memory, bandwidth and invocations for the plan. Requests must finish in that window. Vercel serverless cannot host GPU inference or run model weights, so an imported file in cloud mode is served by a pool host instead. The gateway has no built-in per-client limit unless `NITROGEN_CLOUD_KEY` is set, so Hugging Face limits apply to all callers.
- **The localhost endpoint binds to loopback only.** It always listens on `127.0.0.1`. Without a server key it accepts only loopback `Host` headers and has no authentication. When `NITROGEN_SERVER_KEY` is set or a `server.key` file is in the app data folder, every `/v1/models` and `/v1/chat/completions` request needs `Authorization: Bearer <key>`, and a tunnel or reverse proxy can pass its public `Host` header (auth still applies). Anything that can reach the endpoint or its tunnel URL and has the key can use it while enabled. While the endpoint is on, closing the window hides the app to the Dock and the endpoint keeps running until you quit the app.
- **No streaming for non-streaming endpoint requests.** `/v1/chat/completions` with `stream: false` waits for the full reply.
- **No app-side limits.** Nitrogen adds no request quota, usage limit, token cap, rate limit, metering, or history truncation to cloud chat, and sends the full conversation on every turn. (The free Hugging Face Spaces route is the exception on the gateway side: it shortens input to about 8,000 characters, keeps the last 12 history messages, and caps replies at 512 tokens by default or up to 2,048 when `max_tokens` asks.) There is no token-cap setting in the app, saved limits are cleared on load, and desktop chat never sends `max_tokens`; models use their own limit. It never switches away from a cloud model mid-answer. Hugging Face's and pool hosts' limits still apply.
- **Agent mode needs a cloud model that supports tool calling.** Hugging Face models and imported provider models vary in tool-calling support and reliability; the free Space route does not support agent tools; a model that ignores tools or returns malformed calls can fail the turn. Agent mode buffers each round, so replies are not streamed token by token. Look for tools in the model's supported parameters in the models list. Workspace tools are limited to the chosen folder; writes are off by default. Nitrogen's own app data folder is always blocked from workspace tools, even if it sits inside the workspace. Intermediate tool messages are not persisted in chat history. The agent has no app-side cap on tool rounds, tool calls, delegations, file size, skill text, or Composio output; the model still has its own context and output limits. The self-awareness prompt and repeated-call reminder ask the model to stop when it has enough, but they are not a guarantee: a model can still loop or over-delegate until you press Stop.
- **Workforce mode multiplies model calls on the same route.** Every delegation runs another model conversation on your selected provider and model. More roles and longer tasks mean more tokens, more latency and more exposure of task text and tool results to that provider. Workers share the lead's workspace and permissions, so an enabled role can read files, write files when allowed, or run allowed Composio actions. Roles are prompt instructions, not sandboxes or separate accounts.
- **Composio is optional and third-party.** You need your own Composio account and API key, and each toolkit must be connected in Composio. Nitrogen does not bundle a key, does not control Composio's catalog, pricing, limits or uptime, and only offers tools from toolkits you enable. Tool slugs and schemas come from Composio; the agent can still be misled by prompt injection in content it reads. External actions are off by default: only tools whose slugs look read-only (get, list, search, fetch and similar) can run until you turn on **Allow external actions** in Agent settings. That check is a name heuristic, not a guarantee from Composio, so review connected accounts and enabled toolkits.
- **Linux arm64 needs FP16.** The arm64 `.deb` is compiled with the `fp16` target feature because candle's `gemm-common` requires it (see `.cargo/config.toml`). It runs on ARMv8.2+ CPUs such as Raspberry Pi 5, Graviton, or recent Snapdragon chips, and may crash with an illegal instruction on older ARMv8.0 boards such as Raspberry Pi 4. Use the amd64 build on x86_64 machines.
- **Ad-hoc signed macOS builds.** The macOS app bundle is ad-hoc signed so macOS accepts its signature, but it is not notarized with an Apple Developer ID. The first launch still needs approval in System Settings → Privacy & Security. The Windows and Linux installers are unsigned. To use a Developer ID instead, add Apple signing and notarization environment variables to the release workflow (`APPLE_SIGNING_IDENTITY`, `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, and the notarization credentials from Tauri's macOS signing docs); Tauri uses them in place of the ad-hoc identity.

## Agent mode, skills and integrations

Agent mode is always on and cannot be turned off: there is no Agent toggle and no Agent button in the top bar. It is a cloud-model tool loop. The model runs on Nitrogen Cloud (Auto route, a pinned Hugging Face model, or an imported provider model); tools execute locally in the app or through Composio. The free Hugging Face Spaces route does not support tool calls, and local and self-imported targets run plain chat without tools: the agent loop is never started for a local target, and no local weights are resolved or downloaded by it. Agent mode never downloads a model. Open **Settings → Agent → Agent settings…** (or the command palette) to change the workspace, mode, roles or permissions.

### Workspace tools

Set a workspace folder in **Settings → Agent → Agent settings…**. The folder must already exist. Tools offered to the model:

- `list_files` — list all files and folders inside the workspace.
- `read_file` — read a UTF-8 text file inside the workspace. Returns the whole file, or the range selected by `start_line`/`end_line` (1-based).
- `write_file` — create or overwrite a UTF-8 file inside the workspace. **Off by default**; only offered and allowed when **Allow file writes** is on. Parent folders must already exist.

Paths must be relative to the workspace. Absolute paths, `..` components and symlinks that resolve outside the workspace are refused. Nitrogen's own app data folder (which holds chats, settings, skills and `composio.key`) is always refused, and a workspace inside it is rejected. Writes overwrite existing files without a backup. The workspace folder path is stored in `settings.json`; tool results are sent back to the model.

The agent loop runs model and tool rounds until the model answers or the user stops it. The prompt asks the model to be aware of its own loop: know what result it expects before a tool call, check whether each result answered the question, avoid repeated calls with the same arguments, change approach after repeated failures, and answer once it has enough. When a model repeats the exact same tool call with the same arguments as the previous step, the tool result also gets a self-check reminder to change approach or answer with what it has. There is no fixed round limit in the app. Tool steps are saved with the reply in `meta.tool_steps`; intermediate assistant tool-call and tool-result messages are not kept in chat history. Agent replies are buffered per round, so the final answer appears after the tool rounds finish instead of streaming token by token.

### Workforce mode

In **Settings → Agent → Agent settings…**, pick **Individual** (the standard one agent) or **Workforce**. Workforce keeps the same selected cloud route and model for every role; it does not pick a second model, download weights, or route some roles to a local model. Local targets run plain chat without tools.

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

The agent gets two meta-tools: `composio_search_tools` and `composio_execute_tool`. Search results include each tool's input schema and a read-only hint. Execution is refused unless the tool slug belongs to a toolkit you enabled. By default, tools that do not look read-only are also refused; turn on **Allow external actions** in Agent settings to allow them. This is a conservative slug-name heuristic, not a permission system from Composio, so review connected accounts and enabled toolkits. Composio is a third-party service with its own account, pricing, rate limits and logging rules; tool calls and connected accounts go through Composio with your key. Tool results are sent back to the model, so content the agent reads can influence later tool calls. Review external side effects; the system prompt asks the agent to confirm destructive actions unless you already requested them.

## Models list and Hugging Face catalog

Open the models list from the rail (**Browse all cloud models…**), the model button in the top bar, or the command palette (`Cmd/Ctrl-K` → `model`). The modal puts the live public Hugging Face catalog at the top while the search box is empty; Auto route and local models follow. After an import the search box starts with the new model's name, so **Your models** is at the top. As soon as you type, matching local models move above the Hugging Face results. The single search box filters local models at once and searches Hugging Face as you type (Enter or **Search Hugging Face** runs it immediately). The catalog covers all public Hub models with no token: no text-generation-only filter is applied, the optional `GGUF only` checkbox is off by default, and results page through the live API with **Load more**. The refresh button reloads live results for the current query and filter. Select a repo to inspect:

- downloads, likes, tags, gated status, GGUF and safetensors file lists;
- whether it is a chat model (embedding and other non-chat repos are marked **not chat** and have no chat action);
- how cloud mode will send it: chat-capable repos go to the Nitrogen Cloud gateway, which asks Hugging Face Inference Providers to run the repo id and reports an error when Hugging Face does not serve it;
- whether it can run in-process in Local mode (local actions appear only in Local mode; cloud mode stays cloud).

Actions: in cloud or Auto mode, **Use on Nitrogen Cloud** selects the gateway route for a chat-capable repo. Nothing local is uploaded. Embedding and other non-chat repos show a **not chat** notice instead of this button, because they cannot hold a chat conversation. In Local mode, **Run locally in-process** registers the repo and selects it, and if no tokenizer was found, **Import with a tokenizer…** opens the import dialog with the repo prefilled. Gated repos cannot be downloaded or run locally, but still route to Nitrogen Cloud when they are chat-capable and Hugging Face Inference Providers serves them.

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

After registration: the new model is added to the models list like other models, and Nitrogen opens the models list with the model name in the search box and the new row at the top. Each imported model row has **Cloud** and **Local** buttons. **Cloud** checks for a cloud route: a pool host that shares this model (`local:<name>`; preferred for an imported local file, so the pool host runs the shared file), otherwise a hosted Hugging Face model with the same name (runs the hosted copy), or the Hugging Face repo id (sent to Hugging Face Inference Providers). A pool route runs the shared model file on the pool host; a hosted route runs the hosted model. Pool hosts are used only on a key-protected gateway. When there is no route, **Local** still runs the model on this machine and the cloud check says that no cloud route exists yet. Importing does not change your current model until you pick one.

Removing an imported model from the rail deletes its registry entry and cached weights. A local file that you imported by path is not deleted.

The bundled built-in model appears as read-only (`built-in`); it cannot be removed.

## Localhost OpenAI-compatible endpoint

Enable it in the instrument panel's **Localhost endpoint** section or in Settings. It listens only on `127.0.0.1`, default port `11435` (configurable). Set `NITROGEN_SERVER_KEY` in the app environment, or put the key in a `server.key` file in the app data folder (one line, 16–256 visible ASCII characters; use `0600` permissions on Unix; the app does not create this file), to require `Authorization: Bearer <key>` on every request; without a key the endpoint has no authentication.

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

With a server key set, add `-H 'Authorization: Bearer <key>'` to each request.

Supported `model` values:

- `nitrogen-auto` (or omitted) — the Automatic route through Nitrogen Cloud (Hugging Face catalog, pool models, then the free Space route);
- `hfspace:gpt-oss-20b` — the free Hugging Face Spaces quota route;
- `imported:<preset>:<upstream>` — an imported provider model that is configured in the app; the app sends its saved key only to Nitrogen Cloud per request;
- any Hugging Face repo id or model name — sent to Nitrogen Cloud, which forwards it to Hugging Face Inference Providers;
- `local` — the built-in local model;
- `local:<name>` — a self-imported local model by its readable name; `local:<id>` (its registry id) also works.

`/v1/models` lists imported models as `local:<name>` (the readable model name). That makes a Nitrogen app a pool host. The endpoint always listens on `127.0.0.1`; to make it reachable from Vercel, expose it through a tunnel or reverse proxy, set a server key (`NITROGEN_SERVER_KEY`, or a `server.key` file in the app data folder, 16–256 visible ASCII characters), then put the public base URL (ending in `/v1`) in `NITROGEN_CLOUD_POOL_URLS` and the same key in `NITROGEN_CLOUD_POOL_KEY` on a gateway that has `NITROGEN_CLOUD_KEY` set (pool backends are disabled on a keyless gateway). Without a key, only requests with a loopback `Host` header are accepted. With a key set, a public `Host` header from the tunnel is accepted and every request must send `Authorization: Bearer <key>`. The gateway asks for `/v1/models?local=1`; a Nitrogen 0.10.0+ pool host answers with local models only and skips the cloud catalog, so it does not recurse (older hosts ignore the flag).

Streaming uses server-sent events (`stream: true`), including a final usage chunk when the provider reports usage and `[DONE]`. Errors follow the OpenAI error object shape with an HTTP status. Sampling accepts `temperature`, `top_p`, `max_tokens` or `max_completion_tokens`. If you omit `max_tokens`, Nitrogen sends no output cap and the model uses its own limit; an explicit value here applies only to that endpoint request. The desktop app itself has no token-cap setting and always omits `max_tokens`. Nitrogen adds no request quota, rate limit or history truncation for cloud chat; the full conversation is sent on every turn. Hugging Face rate limits, pool host capacity and context windows still apply.

### Cloud gateway security notes

The gateway sends CORS headers only to the Nitrogen site and Tauri app origins (or `NITROGEN_CLOUD_ALLOWED_ORIGINS`), and has no built-in per-IP rate limit. If you set a server `HF_TOKEN`, also set `NITROGEN_CLOUD_KEY` (and send it from clients) or put the deployment behind a rate-limiting proxy, because non-browser clients can still call the public endpoint. A per-request `x-hf-token` is validated as 8–256 visible ASCII characters, forwarded only to Hugging Face or the free Space, and never logged or echoed. The `x-nitrogen-provider` header is size-limited and accepts only a fixed preset id plus an optional visible-ASCII key; the gateway never accepts a client base URL, never stores imported keys, and redacts echoed keys from upstream errors. Imported catalogs are fetched per request with the caller's key and not shared in the gateway cache. Upstream errors are truncated, metadata cache size is bounded, and response headers are ASCII-sanitized. The local endpoint binds only to `127.0.0.1`; `NITROGEN_SERVER_KEY` (or a `server.key` file in the app data folder) adds constant-time bearer auth and lets a tunnel or reverse proxy pass its public `Host` header. Pool backends load only when `NITROGEN_CLOUD_KEY` is set, so a keyless gateway never lists or calls a pool host. The gateway redacts `NITROGEN_CLOUD_KEY` and `NITROGEN_CLOUD_POOL_KEY` from upstream error messages. `server.key` and `cloud.key` files are accepted only with 16–256 visible ASCII characters.

## Data and privacy

Everything is stored as plain JSON in your OS app-data folder (`dev.Nitrogen.NitrogenLLM`; the exact path is in Settings):

```
settings.json
models.json
chats/<chat-id>.json
skills/<skill-id>/SKILL.md
composio.key            (only if you save a Composio key; 0600 on Unix)
providers.json          (only if you import providers; API keys, 0600 on Unix)
server.key              (only if you create a pool key file; 16–256 visible ASCII chars; use 0600 on Unix)
cloud.key               (only if you create a gateway key file; 16–256 visible ASCII chars; use 0600 on Unix)
integrations.json       (generated Composio user id)
models/<model-id>/weights/...
models/<model-id>/tokenizer/...
```

- No Nitrogen accounts, telemetry, analytics, metering, quotas or paywalls exist in this codebase. If you use Composio integrations, your own Composio API key is stored locally in `composio.key` and sent only to `backend.composio.dev`; it is never returned to the UI or written to logs.
- Cloud prompts go from this app to `nitrogen-cloud.vercel.app` (hosted on Vercel). The gateway forwards them to Hugging Face Inference Providers using a Hugging Face token, to the public community Hugging Face Space for the free quota route, to the imported provider you selected using its key, or to a pool host that shares local models. Your Hugging Face token is sent only to Nitrogen Cloud in the `x-hf-token` header, and Nitrogen Cloud forwards it only to Hugging Face (or the Space). Imported provider keys are read from `providers.json` and sent only to Nitrogen Cloud in the `x-nitrogen-provider` header; they are never returned to the UI, logged, or sent with Hugging Face requests. The gateway does not log or store prompt bodies or tokens, but Vercel, Hugging Face, the Space owner, imported providers and any pool host have their own logging and retention rules. Local models never send prompts over the network after weights and tokenizer files are downloaded.
- Hugging Face catalog browsing uses the public Hub API without a token. Composio requests go to `https://backend.composio.dev/api/v3.1` with your key when you enable integrations; Composio's own privacy terms apply.
- The download page at https://nitrogen-llm.vercel.app is static. It has no backend and sets no cookies. Cloud chat passes through the Vercel-hosted gateway at https://nitrogen-cloud.vercel.app before reaching Hugging Face, the public Space, an imported provider, or a pool host; local runs do not use that gateway.

## Repository layout

```
crates/types   shared serde types used by core and the WASM UI
crates/core    Nitrogen Cloud provider, HF client, registry, store, candle local engine, agent loop, skills, Composio client, OpenAI-compatible server
crates/app     Tauri 2 shell and commands
crates/app/ui  Leptos 0.8 frontend, styles, fonts, bridge.js
cloud          Nitrogen Cloud gateway: Node ESM, no dependencies; tests, Vercel entry, local server
site           Vercel static download page: installers, sizes, SHA-256 checksums, no backend
scripts        icon generator
DESIGN.md      design tokens and rationale
```

## Development notes

- `crates/app/build.rs` runs Trunk for the UI. It uses `target/ui-build` as Trunk's target directory so Trunk does not deadlock on the workspace target lock. Set `NITROGEN_SKIP_UI_BUILD=1` to reuse an existing `crates/app/ui/dist` (for example after running `trunk build --release` in `crates/app/ui`).
- The HTTP client is `reqwest` with rustls. Network timeouts: 15 s connect, 75 s to response headers (195 s for the free Space route), 180 s idle between stream chunks.
- Provider tests use local axum mock servers; runtime and agent tests inject fake providers through `Nitrogen::with_providers`; the local smoke test is `#[ignore]` because it downloads the built-in weights. Gateway tests run with `cd cloud && npm test` against local mock upstreams.

## License

MIT for the code. Bundled fonts are SIL Open Font License 1.1 (see `crates/app/ui/public/fonts/`): OpenMono and Inter, the fonts used by OpenCode.
