// Nitrogen Cloud: a small OpenAI-compatible gateway. It serves Hugging Face models
// through Hugging Face Inference Providers, a free Hugging Face Spaces quota, self-imported
// models shared by Nitrogen apps in the pool, and providers imported into Nitrogen.
import { timingSafeEqual } from "node:crypto";

export const VERSION = "2.2.0";
const MAX_BODY_BYTES = 4 * 1024 * 1024;
const MAX_ERROR_BYTES = 16 * 1024;
const MAX_MODEL_CHARS = 256;
const MAX_PROVIDER_HEADER_CHARS = 4096;
const HF_SPACE_BASE_URL = "https://merterbak-gpt-oss-20b-demo.hf.space";
const HF_SPACE_MODEL = "gpt-oss-20b";
const HF_SPACE_CATALOG_ID = "hfspace:gpt-oss-20b";
const HF_SPACE_SUBMIT_PATH = "/gradio_api/call/chat";
const HF_SPACE_TIMEOUT_MS = 180_000;
const HF_SPACE_MAX_BYTES = 2 * 1024 * 1024;

// Fixed provider presets. The browser sends only the preset id and the user's API key in
// x-nitrogen-provider; base URLs never come from the client, so the gateway cannot be
// turned into an open proxy or SSRF tool. Keep ids in sync with crates/types/src/lib.rs.
export const PROVIDER_PRESETS = Object.freeze({
  openrouter: {
    id: "openrouter",
    name: "OpenRouter",
    baseUrl: "https://openrouter.ai/api/v1",
    requiresKey: true,
    note: "OpenRouter routes many models, including some with a free tier. Your key is stored only on your device.",
  },
  groq: {
    id: "groq",
    name: "Groq",
    baseUrl: "https://api.groq.com/openai/v1",
    requiresKey: true,
    note: "Groq serves open models with a free tier and paid usage. Your key is stored only on your device.",
  },
  gemini: {
    id: "gemini",
    name: "Google Gemini",
    baseUrl: "https://generativelanguage.googleapis.com/v1beta/openai",
    requiresKey: true,
    note: "Google AI Studio keys can use Gemini models, including a free tier. Your key is stored only on your device.",
  },
  together: {
    id: "together",
    name: "Together AI",
    baseUrl: "https://api.together.xyz/v1",
    requiresKey: true,
    note: "Together AI serves open models. Your key is stored only on your device.",
  },
  deepseek: {
    id: "deepseek",
    name: "DeepSeek",
    baseUrl: "https://api.deepseek.com/v1",
    requiresKey: true,
    note: "DeepSeek serves its own chat models. Your key is stored only on your device.",
  },
  mistral: {
    id: "mistral",
    name: "Mistral AI",
    baseUrl: "https://api.mistral.ai/v1",
    requiresKey: true,
    note: "Mistral AI serves Mistral and other models. Your key is stored only on your device.",
  },
  xai: {
    id: "xai",
    name: "xAI",
    baseUrl: "https://api.x.ai/v1",
    requiresKey: true,
    note: "xAI serves Grok models. Your key is stored only on your device.",
  },
  openai: {
    id: "openai",
    name: "OpenAI",
    baseUrl: "https://api.openai.com/v1",
    requiresKey: true,
    note: "OpenAI serves GPT models. Your key is stored only on your device.",
  },
  fireworks: {
    id: "fireworks",
    name: "Fireworks AI",
    baseUrl: "https://api.fireworks.ai/inference/v1",
    requiresKey: true,
    note: "Fireworks AI serves open models. Your key is stored only on your device.",
  },
  pollinations: {
    id: "pollinations",
    name: "Pollinations (free)",
    baseUrl: "https://text.pollinations.ai/openai",
    requiresKey: false,
    defaultModel: "openai-fast",
    note: "Free anonymous tier: no key, one reply at a time, about 100 replies a day per IP, best effort.",
  },
});
const PROVIDER_HEADER = "x-nitrogen-provider";
const DEFAULT_CATALOG_TTL_MS = 10 * 60 * 1000;
const FAILED_CATALOG_TTL_MS = 30 * 1000;
const CHAT_FIELDS = [
  "temperature",
  "top_p",
  "max_tokens",
  "max_completion_tokens",
  "tools",
  "tool_choice",
  "parallel_tool_calls",
  "stop",
  "presence_penalty",
  "frequency_penalty",
  "seed",
  "response_format",
  "reasoning_effort",
  "reasoning",
  "stream_options",
];
const NON_CHAT_ID = /embed|whisper|tts|rerank|stable-diffusion|moderation|bge-|image|video|audio|speech/i;
// Keep these lists in sync with crates/types/src/lib.rs; a test checks parity.
export const EMBEDDING_PIPELINE_TAGS = ["sentence-similarity", "feature-extraction", "image-feature-extraction"];
export const NON_CHAT_PIPELINE_TAGS = [
  ...EMBEDDING_PIPELINE_TAGS,
  "text-ranking",
  "text-classification",
  "token-classification",
  "fill-mask",
  "zero-shot-classification",
  "question-answering",
  "table-question-answering",
  "translation",
  "summarization",
  "text-to-speech",
  "automatic-speech-recognition",
  "audio-classification",
  "image-classification",
  "image-segmentation",
  "object-detection",
  "depth-estimation",
  "mask-generation",
  "video-classification",
  "text-to-image",
  "image-to-image",
  "unconditional-image-generation",
  "image-to-video",
  "text-to-video",
  "visual-question-answering",
  "text-to-3d",
  "image-to-3d",
];
const EMBEDDING_PIPELINES = new Set(EMBEDDING_PIPELINE_TAGS);
const NON_CHAT_PIPELINES = new Set(NON_CHAT_PIPELINE_TAGS);
// Fast name check for well-known embedding and non-chat families. Unknown repo ids are
// classified from public Hugging Face metadata before routing.
const NON_CHAT_ONLY_MODEL_ID =
  /(?:^|[\/\-_.])(cross-encoder|rerank|rerankers?|whisper|tts|stable-diffusion|moderation)(?:$|[\/\-_.:\d])/i;
const EMBEDDING_MODEL_ID =
  /(?:^|[\/\-_.])(embed|embeddings?|embeddinggemma|minilm|mpnet|sentence-transformers|bge|e5|gte|mxbai|arctic-embed|contriever|specter|uae|clip)(?:$|[\/\-_.:\d])/i;

export function nonChatModelReason(model) {
  const id = typeof model === "string" ? model.trim() : "";
  if (!id) return null;
  if (NON_CHAT_ONLY_MODEL_ID.test(id)) return "non-chat";
  return EMBEDDING_MODEL_ID.test(id) ? "embedding" : null;
}

export function hfNonChatReason(meta) {
  if (!meta || typeof meta !== "object") return null;
  const pipeline = typeof meta.pipeline_tag === "string" ? meta.pipeline_tag.trim().toLowerCase() : "";
  if (pipeline) {
    if (!NON_CHAT_PIPELINES.has(pipeline)) return null;
    return EMBEDDING_PIPELINES.has(pipeline) ? "embedding" : "non-chat";
  }
  const library = typeof meta.library_name === "string" ? meta.library_name.trim().toLowerCase() : "";
  if (library === "sentence-transformers") return "embedding";
  const tags = Array.isArray(meta.tags) ? meta.tags.map((tag) => String(tag).toLowerCase()) : [];
  if (tags.includes("sentence-transformers") || tags.includes("feature-extraction") || tags.includes("text-embeddings-inference")) {
    return "embedding";
  }
  const architectures = Array.isArray(meta?.config?.architectures) ? meta.config.architectures.map((arch) => String(arch)) : [];
  const encoder = /^(bert|distilbert|roberta|xlmroberta|mpnet|electra|albert|deberta|clip|sentencetransformer)/i;
  if (architectures.some((arch) => encoder.test(arch))) return "embedding";
  return null;
}

function nonChatMessage(model, reason) {
  if (reason === "embedding") {
    return `“${model}” is an embedding model. It turns text into vectors for search and similarity. It cannot write chat replies. Choose a chat model, for example “nitrogen-auto”.`;
  }
  return `“${model}” is not a chat model. It cannot write chat replies. Choose a chat model, for example “nitrogen-auto”.`;
}

export function normalizeModelName(value) {
  let name = String(value || "")
    .trim()
    .toLowerCase();
  name = name.split(/[\\/]/).pop() || "";
  name = name.replace(/^local:/, "");
  const colon = name.indexOf(":");
  if (colon > 0) name = name.slice(0, colon);
  name = name.replace(/\.gguf$/, "").replace(/^meta-/, "");
  const suffixes = [
    /[-_.]gguf$/,
    /[-_.](?:q\d[0-9a-z_]*|iq\d[0-9a-z_]*|f16|bf16|fp16|fp8|awq|gptq|4bit|8bit|mlx|w4a16|w8a8|int4|int8)$/,
    /[-_.](?:i1|imatrix)$/,
    /[-_.](?:instruct|chat|it)$/,
  ];
  let changed = true;
  while (changed) {
    changed = false;
    for (const pattern of suffixes) {
      if (pattern.test(name)) {
        name = name.replace(pattern, "");
        changed = true;
      }
    }
  }
  return name.replace(/[^a-z0-9]/g, "");
}

const SUGGEST_SKIP = new Set([
  "gguf",
  "ggml",
  "mlx",
  "instruct",
  "chat",
  "it",
  "base",
  "model",
  "models",
  "local",
  "awq",
  "gptq",
  "fp16",
  "bf16",
  "fp8",
  "i1",
  "imatrix",
]);

function modelWords(value) {
  let name = String(value || "").toLowerCase();
  name = name.split(/[\\/]/).pop() || "";
  name = name.replace(/^local:/, "").replace(/\.gguf$/, "");
  return new Set(name.split(/[^a-z0-9]+/).filter((word) => word.length >= 2 && !SUGGEST_SKIP.has(word)));
}

// Offers the nearest catalog models when nothing matches, so an unknown request
// still has a useful next step.
export function suggestHosted(models, requested, limit = 3) {
  const want = modelWords(requested);
  if (!want.size) return [];
  const ranked = [];
  for (const id of models) {
    const have = modelWords(id);
    let shared = 0;
    for (const word of want) {
      if (have.has(word)) shared += 1;
    }
    if (shared >= 2) ranked.push({ id, shared });
  }
  ranked.sort((a, b) => b.shared - a.shared || a.id.length - b.id.length || a.id.localeCompare(b.id));
  const out = [];
  const seen = new Set();
  for (const item of ranked) {
    const key = normalizeModelName(item.id);
    if (seen.has(key)) continue;
    seen.add(key);
    out.push(item.id);
    if (out.length >= limit) break;
  }
  return out;
}

// Hugging Face router catalog entries are chat models when they output text, are not a
// known non-chat family, and have at least one live inference provider.
export function isHfChatModel(model) {
  const id = typeof model?.id === "string" ? model.id.trim() : "";
  if (!id || NON_CHAT_ID.test(id) || nonChatModelReason(id)) return false;
  const arch = model.architecture;
  if (arch && Array.isArray(arch.output_modalities) && !arch.output_modalities.includes("text")) return false;
  const providers = Array.isArray(model.providers) ? model.providers : [];
  if (providers.length) {
    const live = providers.filter((provider) => provider && (provider.status === undefined || provider.status === "live"));
    if (!live.length) return false;
  }
  return true;
}

// Self-imported models come from a Nitrogen app's local OpenAI endpoint. It lists them
// as `local:<id>`; the built-in fallback and cloud catalog entries are not pool models.
export function isPoolChatModel(model) {
  const id = typeof model?.id === "string" ? model.id.trim() : "";
  if (!id.startsWith("local:")) return false;
  const inner = id.slice("local:".length).trim();
  if (!inner || inner === "builtin") return false;
  return !NON_CHAT_ID.test(inner) && !nonChatModelReason(inner);
}

function trimBase(value) {
  return String(value || "").trim().replace(/\/+$/, "");
}

function isRepoId(value) {
  return /^[A-Za-z0-9][A-Za-z0-9._-]*\/[A-Za-z0-9][A-Za-z0-9._-]*$/.test(value);
}

function poolUrlsFromEnv(env) {
  const raw = [env.NITROGEN_CLOUD_POOL_URLS, env.NITROGEN_CLOUD_RUNNER_URL]
    .filter((value) => typeof value === "string" && value.trim())
    .join(",");
  const seen = new Set();
  const out = [];
  for (const part of raw.split(",")) {
    const url = trimBase(part);
    if (!/^https?:\/\/[^\s/]+/i.test(url) || seen.has(url)) continue;
    seen.add(url);
    out.push(url);
  }
  return out;
}

function hfTokenFor(ctx) {
  const env = ctx?.env || {};
  const token = (ctx?.hfToken || env.HF_TOKEN || env.HUGGINGFACE_HUB_TOKEN || "").trim();
  return token || null;
}

// A client may bring its own Hugging Face token in x-hf-token. It is forwarded only to
// the Hugging Face backend and never logged, stored, or echoed.
export function validHfToken(raw) {
  const token = typeof raw === "string" ? raw.trim() : "";
  if (!token) return null;
  if (token.length < 8 || token.length > 256) return null;
  if (!/^[\x21-\x7e]+$/.test(token)) return null;
  return token;
}

export function validProviderKey(raw) {
  if (raw === undefined || raw === null) return "";
  if (typeof raw !== "string" || raw.length > 512) return null;
  if (raw.length && !/^[\x21-\x7e]+$/.test(raw)) return null;
  return raw;
}

// Parses the optional x-nitrogen-provider header. The preset must be one of the fixed
// entries above; the key is optional only for presets that do not need one.
export function parseProviderHeader(raw) {
  const text = typeof raw === "string" ? raw.trim() : "";
  if (!text) return { ok: true, provider: null };
  if (text.length > MAX_PROVIDER_HEADER_CHARS) {
    return { ok: false, status: 400, code: "invalid_provider", message: "The x-nitrogen-provider header is too large." };
  }
  let value;
  try {
    value = JSON.parse(text);
  } catch {
    return { ok: false, status: 400, code: "invalid_provider", message: "The x-nitrogen-provider header must be valid JSON." };
  }
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return { ok: false, status: 400, code: "invalid_provider", message: "The x-nitrogen-provider header must be a JSON object." };
  }
  const rawPreset = typeof value.preset === "string" ? value.preset.trim().toLowerCase() : "";
  if (!rawPreset || !/^[a-z0-9-]{1,40}$/.test(rawPreset)) {
    return { ok: false, status: 400, code: "invalid_provider", message: "The provider preset id is not valid." };
  }
  const definition = Object.prototype.hasOwnProperty.call(PROVIDER_PRESETS, rawPreset) ? PROVIDER_PRESETS[rawPreset] : null;
  if (!definition) {
    return { ok: false, status: 400, code: "unknown_provider", message: `Unknown provider preset “${rawPreset}”.` };
  }
  const apiKey = validProviderKey(value.apiKey);
  if (apiKey === null) {
    return {
      ok: false,
      status: 400,
      code: "invalid_provider_key",
      message: "The provider API key must be printable ASCII with no spaces (up to 512 characters).",
    };
  }
  if (definition.requiresKey && !apiKey) {
    return {
      ok: false,
      status: 400,
      code: "provider_key_required",
      message: `${definition.name} needs an API key. Import it in Nitrogen first.`,
    };
  }
  return { ok: true, provider: { preset: rawPreset, apiKey } };
}

function isProviderChatModel(model) {
  const id = typeof model?.id === "string" ? model.id.trim() : "";
  if (!id || NON_CHAT_ID.test(id) || nonChatModelReason(id)) return false;
  return true;
}

// An imported provider is built per request and never cached: different users send
// different API keys for the same preset, and catalogs must not leak between them.
function importedBackend(provider) {
  const definition = provider && Object.prototype.hasOwnProperty.call(PROVIDER_PRESETS, provider.preset) ? PROVIDER_PRESETS[provider.preset] : null;
  if (!definition) return null;
  return {
    id: `imported:${definition.id}`,
    kind: "imported",
    preset: definition.id,
    imported: true,
    ephemeral: true,
    name: definition.name,
    baseUrl: definition.baseUrl,
    modelsPath: definition.modelsPath,
    chatPath: definition.chatPath,
    defaultModel: definition.defaultModel || "",
    catalog: true,
    catalogWithoutAuth: !definition.requiresKey,
    autoEligible: false,
    note: `${definition.note} Imported in Nitrogen; the key stays on the device and is sent only with your requests.`,
    configured: () => true,
    auth: () => provider.apiKey || null,
    acceptModel: isProviderChatModel,
    key: provider.apiKey || "",
  };
}

export function defaultBackends(env = process.env) {
  const hfBase = trimBase(env.NITROGEN_CLOUD_HF_URL) || "https://router.huggingface.co/v1";
  const backends = [
    {
      id: "hf",
      name: "Hugging Face Inference Providers",
      baseUrl: hfBase,
      defaultModel: (env.NITROGEN_CLOUD_HF_MODEL || "").trim(),
      catalog: true,
      // The router's model list is public, so the catalog loads even without a token.
      catalogWithoutAuth: true,
      autoEligible: true,
      acceptsToken: true,
      note: "Hugging Face Inference Providers. Needs a Hugging Face token: HF_TOKEN on this server, or your own token sent by Nitrogen. Calls use your Hugging Face inference credits.",
      configured: (ctx) => Boolean(hfTokenFor(ctx)),
      auth: (ctx) => hfTokenFor(ctx),
      acceptModel: isHfChatModel,
    },
  ];
  const poolUrls = poolUrlsFromEnv(env);
  poolUrls.forEach((url, index) => {
    const single = poolUrls.length === 1;
    backends.push({
      id: index === 0 ? "pool" : `pool-${index + 1}`,
      name: single ? "Nitrogen Pool" : `Nitrogen Pool ${index + 1}`,
      baseUrl: url,
      defaultModel: "",
      catalog: true,
      // The pool host lists only its local models for this flag. Without it a Nitrogen app
      // that also uses Nitrogen Cloud calls the gateway catalog from its own /v1/models,
      // which calls the pool catalog again and recurses.
      modelsPath: "/models?local=1",
      autoEligible: true,
      note: "Self-imported models shared by a Nitrogen app in the cloud pool. The model file runs on the host that shares it.",
      // Pool hosts run on someone else's hardware, so the gateway lists and calls them
      // only when the whole gateway is gated by NITROGEN_CLOUD_KEY. A keyless public
      // gateway must not let anonymous callers spend the pool host's compute through
      // local:<name> or nitrogen-auto.
      configured: (ctx) => Boolean(String(ctx?.env?.NITROGEN_CLOUD_KEY || "").trim()),
      auth: (ctx) => trimBase(ctx.env.NITROGEN_CLOUD_POOL_KEY) || null,
      acceptModel: isPoolChatModel,
    });
  });
  // Free Hugging Face model route. A public Space runs openai/gpt-oss-20b on ZeroGPU.
  // A free Hugging Face account gets a small daily GPU quota; anonymous calls use a
  // smaller shared quota. The Space is community-hosted, so prompts go to that Space.
  backends.push({
    id: "hfspace",
    kind: "hfspace",
    name: "Hugging Face Spaces (free quota)",
    baseUrl: trimBase(env.NITROGEN_CLOUD_HFSPACE_URL) || HF_SPACE_BASE_URL,
    defaultModel: HF_SPACE_CATALOG_ID,
    catalog: true,
    catalogWithoutAuth: true,
    autoEligible: true,
    staticModels: [
      {
        id: HF_SPACE_CATALOG_ID,
        name: HF_SPACE_MODEL,
        context_length: 131072,
        max_output_tokens: 4096,
      },
    ],
    note: `Hugging Face model ${HF_SPACE_MODEL} on a public Hugging Face Space. Free Hugging Face accounts get a small daily ZeroGPU quota; anonymous calls use a smaller shared quota. The Space is community-hosted, so prompts go to that Space. This route shortens input to about 8,000 characters, keeps the last 12 history messages, and caps replies at 512 tokens unless max_tokens asks for up to 2,048. It does not support agent tool calls.`,
    configured: () => true,
    auth: () => null,
    acceptModel: (raw) => raw?.id === HF_SPACE_CATALOG_ID || raw?.id === HF_SPACE_MODEL,
  });
  return backends;
}

function httpError(status, message, type = "invalid_request_error") {
  const error = new Error(message);
  error.status = status;
  error.type = type;
  return error;
}

function truncate(text, limit) {
  const chars = Array.from(String(text || ""));
  return chars.length <= limit ? chars.join("") : `${chars.slice(0, limit).join("")}…`;
}

// Remove any caller key, server key or pool token that an upstream might echo in an error message.
function redactSecrets(message, ctx, backend) {
  let text = String(message ?? "");
  const env = ctx?.env || {};
  for (const raw of [ctx?.hfToken, backend?.key, env.NITROGEN_CLOUD_POOL_KEY, env.NITROGEN_CLOUD_KEY]) {
    const secret = typeof raw === "string" ? raw.trim() : "";
    if (secret.length >= 4) text = text.split(secret).join("[redacted]");
  }
  return text;
}

function positiveInt(value) {
  const n = Number(value);
  return Number.isFinite(n) && n > 0 ? Math.floor(n) : null;
}

function maxProviderNumber(raw, key) {
  const providers = Array.isArray(raw?.providers) ? raw.providers : [];
  let best = null;
  for (const provider of providers) {
    const value = positiveInt(provider?.[key]);
    if (value !== null && (best === null || value > best)) best = value;
  }
  return best;
}

function toModel(backend, raw) {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
  const id = typeof raw.id === "string" ? raw.id.trim() : typeof raw.name === "string" ? raw.name.trim() : "";
  if (!id || id.length > 200 || /[\u0000-\u001f\u007f]/.test(id)) return null;
  if (backend.acceptModel && !backend.acceptModel(raw)) return null;
  const modelId = backend.imported ? `imported:${backend.preset}:${id}` : id;
  if (modelId.length > MAX_MODEL_CHARS) return null;
  const context = positiveInt(
    raw.context_length ??
      raw.context_window ??
      raw.top_provider?.context_length ??
      raw.max_model_len ??
      maxProviderNumber(raw, "context_length"),
  );
  const maxOut = positiveInt(
    raw.max_output_tokens ??
      raw.max_tokens ??
      raw.max_output ??
      raw.top_provider?.max_completion_tokens ??
      maxProviderNumber(raw, "max_completion_tokens"),
  );
  const model = {
    id: modelId,
    object: "model",
    created: 0,
    owned_by: backend.id,
    provider: backend.id,
    provider_name: backend.name,
  };
  if (context !== null) model.context_length = context;
  if (maxOut !== null) model.max_output_tokens = maxOut;
  if (backend.note) model.note = backend.note;
  if (raw.reasoning?.mandatory === true) model.reasoning_mandatory = true;
  return model;
}

function headerValue(req, name) {
  const value = req?.headers?.[name];
  if (Array.isArray(value)) return value[0] || "";
  return typeof value === "string" ? value : "";
}

// Response headers accept only visible ASCII here; model ids and upstream retry values
// may contain other characters that would make Node throw.
function headerSafe(value, max = 200) {
  return String(value ?? "")
    .replace(/[^\x20-\x7e]/g, "_")
    .slice(0, max);
}

function retryAfterSafe(value) {
  const text = headerSafe(value, 64).replace(/[^0-9A-Za-z, -]/g, "").trim();
  return text || undefined;
}

function cacheSetBounded(map, key, value, limit = 500) {
  if (map.size >= limit && !map.has(key)) map.delete(map.keys().next().value);
  map.set(key, value);
}

function isConfigured(backend, ctx) {
  try {
    return backend.configured ? Boolean(backend.configured(ctx)) : true;
  } catch {
    return false;
  }
}

function backendAuth(backend, ctx) {
  try {
    return typeof backend.auth === "function" ? backend.auth(ctx) || null : backend.auth || null;
  } catch {
    return null;
  }
}

function joinUrl(base, path) {
  const cleanBase = trimBase(base);
  const cleanPath = path.startsWith("/") ? path : `/${path}`;
  return `${cleanBase}${cleanPath}`;
}

const DEFAULT_CORS_ORIGINS = [
  "https://nitrogen-llm.vercel.app",
  "tauri://localhost",
  "http://tauri.localhost",
  "https://tauri.localhost",
];

function allowedCorsOrigins(env) {
  const raw = String(env.NITROGEN_CLOUD_ALLOWED_ORIGINS || "").trim();
  if (!raw) return DEFAULT_CORS_ORIGINS;
  return raw.split(",").map((origin) => origin.trim()).filter(Boolean);
}

// Only known browser origins get CORS headers. The desktop app calls the gateway from
// native Rust HTTP, so arbitrary websites cannot use the keyless routes from a browser.
function setCors(req, res, env) {
  const origin = headerValue(req, "origin");
  if (origin && allowedCorsOrigins(env).includes(origin)) {
    res.setHeader("access-control-allow-origin", origin);
    res.setHeader("vary", "Origin");
  }
  res.setHeader("access-control-allow-methods", "GET, POST, OPTIONS");
  res.setHeader("access-control-allow-headers", "authorization, content-type, x-hf-token, x-nitrogen-provider");
  res.setHeader("access-control-expose-headers", "x-nitrogen-backend, x-nitrogen-model, retry-after");
}

function sendJson(res, status, payload) {
  if (res.writableEnded) return;
  res.statusCode = status;
  res.setHeader("content-type", "application/json; charset=utf-8");
  res.setHeader("cache-control", "no-store");
  res.end(JSON.stringify(payload));
}

function sendError(res, status, message, type = "invalid_request_error", code) {
  sendJson(res, status, {
    error: {
      message,
      type,
      code: code || type,
      param: null,
    },
  });
}

function authorized(req, expectedKey) {
  const header = headerValue(req, "authorization");
  const match = /^Bearer\s+(.+)$/i.exec(header.trim());
  if (!match) return false;
  const given = Buffer.from(match[1], "utf8");
  const expected = Buffer.from(expectedKey, "utf8");
  return given.length === expected.length && timingSafeEqual(given, expected);
}

function readBody(req, maxBytes) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    let total = 0;
    let settled = false;
    const fail = (err) => {
      if (settled) return;
      settled = true;
      reject(err);
    };
    req.on("data", (chunk) => {
      if (settled) return;
      const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
      total += buf.length;
      if (total > maxBytes) {
        fail(httpError(413, `Request body is larger than ${maxBytes} bytes.`, "payload_too_large"));
        return;
      }
      chunks.push(buf);
    });
    req.on("end", () => {
      if (settled) return;
      settled = true;
      resolve(Buffer.concat(chunks));
    });
    req.on("error", (err) => fail(httpError(400, `Could not read request body: ${err.message}`)));
  });
}

async function parseChatBody(req, ctx) {
  const declared = Number(headerValue(req, "content-length") || "0");
  if (Number.isFinite(declared) && declared > ctx.maxBodyBytes) {
    throw httpError(413, `Request body is larger than ${ctx.maxBodyBytes} bytes.`, "payload_too_large");
  }
  let raw;
  if (req.body !== undefined && req.body !== null && typeof req.body === "object" && !Buffer.isBuffer(req.body)) {
    raw = Buffer.from(JSON.stringify(req.body));
  } else if (typeof req.body === "string") {
    raw = Buffer.from(req.body);
  } else if (Buffer.isBuffer(req.body)) {
    raw = req.body;
  } else {
    raw = await readBody(req, ctx.maxBodyBytes);
  }
  if (raw.length > ctx.maxBodyBytes) {
    throw httpError(413, `Request body is larger than ${ctx.maxBodyBytes} bytes.`, "payload_too_large");
  }
  let body;
  try {
    body = JSON.parse(raw.toString("utf8"));
  } catch {
    throw httpError(400, "Request body must be valid JSON.");
  }
  return validateChatBody(body);
}

function validateChatBody(body) {
  if (!body || typeof body !== "object" || Array.isArray(body)) {
    throw httpError(400, "Request body must be a JSON object.");
  }
  const rawModel = body.model === undefined || body.model === null ? "nitrogen-auto" : body.model;
  if (typeof rawModel !== "string") throw httpError(400, "model must be a string.");
  const model = rawModel.trim();
  if (!model || model.length > MAX_MODEL_CHARS || /[\u0000-\u001f\u007f]/.test(model)) {
    throw httpError(400, `model must be 1–${MAX_MODEL_CHARS} characters with no control characters.`);
  }
  if (!Array.isArray(body.messages) || body.messages.length === 0) {
    throw httpError(400, "messages must be a non-empty array.");
  }
  if (body.messages.length > 4000) throw httpError(400, "messages has too many entries.");
  body.messages.forEach((message, index) => {
    if (!message || typeof message !== "object" || Array.isArray(message)) {
      throw httpError(400, `messages[${index}] must be an object.`);
    }
    if (typeof message.role !== "string" || !message.role.trim()) {
      throw httpError(400, `messages[${index}].role must be a non-empty string.`);
    }
    if (
      message.content !== undefined &&
      message.content !== null &&
      typeof message.content !== "string" &&
      !Array.isArray(message.content)
    ) {
      throw httpError(400, `messages[${index}].content must be a string, array, or null.`);
    }
  });
  if (body.stream !== undefined && typeof body.stream !== "boolean") {
    throw httpError(400, "stream must be a boolean.");
  }
  if (body.tools !== undefined && !Array.isArray(body.tools)) {
    throw httpError(400, "tools must be an array.");
  }
  const out = { model, messages: body.messages, stream: body.stream === true };
  for (const key of CHAT_FIELDS) {
    if (body[key] !== undefined) out[key] = body[key];
  }
  // No gateway output cap. Treat zero, negative, or invalid limits as "no limit" so the
  // upstream model's own maximum applies. Positive values pass through as integers.
  for (const key of ["max_tokens", "max_completion_tokens"]) {
    if (out[key] === undefined) continue;
    const raw = out[key];
    const value = typeof raw === "number" ? raw : typeof raw === "string" && raw.trim() !== "" ? Number(raw) : NaN;
    if (!Number.isFinite(value) || value <= 0) {
      delete out[key];
    } else {
      out[key] = Math.floor(value);
    }
  }
  return out;
}

function extractUpstreamError(raw) {
  const text = String(raw || "").trim();
  if (!text) return "empty error response";
  try {
    const value = JSON.parse(text);
    const err = value?.error;
    if (typeof err === "string" && err.trim()) return truncate(err, 500);
    if (err && typeof err === "object" && typeof err.message === "string" && err.message.trim()) {
      return truncate(err.code ? `${err.message} (${err.code})` : err.message, 500);
    }
    for (const key of ["message", "detail"]) {
      if (typeof value?.[key] === "string" && value[key].trim()) return truncate(value[key], 500);
    }
    return truncate(text, 500);
  } catch {
    return truncate(text.replace(/<[^>]+>/g, " ").replace(/\s+/g, " ").trim(), 500);
  }
}

function isFailoverStatus(status) {
  // 400/405/406/415/422 are often provider-specific (bad redirect, unsupported field,
  // model missing on that host), so another backend with the same model may still answer.
  return [400, 401, 402, 403, 404, 405, 406, 408, 409, 415, 422, 425, 429].includes(status) || status >= 500;
}

function createGate() {
  const controllers = new Set();
  return {
    claimed: false,
    controllers,
    claim(controller) {
      if (this.claimed) return false;
      this.claimed = true;
      for (const other of controllers) {
        if (other !== controller) other.abort();
      }
      return true;
    },
    abortAll() {
      for (const controller of controllers) controller.abort();
    },
  };
}

function errorTypeForStatus(status) {
  if (status === 401) return "authentication_error";
  if (status === 403) return "permission_error";
  if (status === 404) return "model_not_found";
  if (status === 429) return "rate_limit_error";
  if (status === 400 || status === 422) return "invalid_request_error";
  return "upstream_error";
}

async function safeResponseText(response, maxBytes) {
  if (!response.body) return "";
  const reader = response.body.getReader();
  const chunks = [];
  let total = 0;
  const timer = setTimeout(() => {
    reader.cancel().catch(() => {});
  }, 10_000);
  try {
    while (total < maxBytes) {
      const { value, done } = await reader.read();
      if (done) break;
      if (value?.byteLength) {
        chunks.push(Buffer.from(value));
        total += value.byteLength;
      }
    }
  } catch {
    // Keep the bytes already read; the caller shows a generic error if none parsed.
  } finally {
    clearTimeout(timer);
    try {
      await reader.cancel();
    } catch {
      // Stream already closed.
    }
  }
  return Buffer.concat(chunks).subarray(0, maxBytes).toString("utf8");
}

// True once a response carries real output. An SSE stream that has only comment
// keep-alives or empty lines is still waiting.
function responseHasContent(buffer, isSse) {
  if (!buffer.length) return false;
  if (!isSse) {
    for (const byte of buffer) {
      if (byte !== 0x20 && byte !== 0x09 && byte !== 0x0a && byte !== 0x0d) return true;
    }
    return false;
  }
  const text = buffer.toString("utf8");
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.trimStart();
    if (!line || line.startsWith(":")) continue;
    if (line.startsWith("data:")) {
      if (line.slice(5).trim()) return true;
    } else if (!line.startsWith("event:") && !line.startsWith("id:") && !line.startsWith("retry:")) {
      return true;
    }
  }
  return false;
}

function readWithIdleTimeout(reader, ms, controller) {
  return new Promise((resolve, reject) => {
    let settled = false;
    const timer = setTimeout(() => {
      if (settled) return;
      settled = true;
      controller.abort();
      reject(new Error(`stream idle for ${Math.max(1, Math.round(ms / 1000))} seconds`));
    }, ms);
    reader.read().then(
      (value) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        resolve(value);
      },
      (err) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        reject(err);
      },
    );
  });
}

function waitForDrain(res) {
  return new Promise((resolve) => {
    const done = () => {
      res.off("drain", done);
      res.off("close", done);
      resolve();
    };
    res.on("drain", done);
    res.on("close", done);
  });
}

export function createCloudHandler(options = {}) {
  const env = options.env || process.env;
  const fetchImpl = options.fetchImpl || globalThis.fetch.bind(globalThis);
  const nowFn = options.now || (() => Date.now());
  const catalogTtlMs = options.catalogTtlMs ?? DEFAULT_CATALOG_TTL_MS;
  const backends = options.backends || defaultBackends(env);
  const backendById = new Map(backends.map((backend) => [backend.id, backend]));
  const catalogCache = new Map();
  const hfMetaCache = new Map();

  function contextFor(req, hfToken, provider) {
    const oidc = headerValue(req, "x-vercel-oidc-token") || (env.VERCEL_OIDC_TOKEN || "").trim();
    return {
      env,
      fetch: fetchImpl,
      now: nowFn,
      oidcToken: oidc || null,
      hfToken: hfToken || null,
      provider: provider || null,
      catalogTimeoutMs: options.catalogTimeoutMs ?? 8000,
      headerTimeoutMs: options.headerTimeoutMs ?? 45_000,
      idleTimeoutMs: options.idleTimeoutMs ?? 300_000,
      hedgeDelayMs: options.hedgeDelayMs ?? 700,
      hfMetaTimeoutMs: options.hfMetaTimeoutMs ?? 3000,
      maxBodyBytes: options.maxBodyBytes ?? MAX_BODY_BYTES,
    };
  }

  async function hfRepoNonChatReason(repo, ctx) {
    const hit = hfMetaCache.get(repo);
    if (hit && ctx.now() - hit.at < catalogTtlMs) return hit.reason;
    const match = /^([A-Za-z0-9][A-Za-z0-9._-]*)\/([A-Za-z0-9][A-Za-z0-9._-]*)$/.exec(repo);
    if (!match) return null;
    const url = `https://huggingface.co/api/models/${encodeURIComponent(match[1])}/${encodeURIComponent(match[2])}`;
    try {
      const response = await ctx.fetch(url, {
        headers: { accept: "application/json" },
        signal: AbortSignal.timeout(ctx.hfMetaTimeoutMs),
      });
      if (!response.ok) return null;
      const reason = hfNonChatReason(await response.json());
      cacheSetBounded(hfMetaCache, repo, { at: ctx.now(), reason });
      return reason;
    } catch {
      return null;
    }
  }

  async function fetchBackendCatalog(backend, ctx) {
    if (Array.isArray(backend.staticModels)) {
      return backend.staticModels.map((raw) => toModel(backend, raw)).filter(Boolean);
    }
    const headers = { accept: "application/json" };
    const token = backendAuth(backend, ctx);
    if (token) headers.authorization = `Bearer ${token}`;
    const response = await ctx.fetch(joinUrl(backend.baseUrl, backend.modelsPath || "/models"), {
      headers,
      signal: AbortSignal.timeout(ctx.catalogTimeoutMs),
    });
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    const data = await response.json();
    const items = Array.isArray(data?.data) ? data.data : Array.isArray(data) ? data : [];
    const seen = new Set();
    const models = [];
    for (const raw of items) {
      const model = toModel(backend, raw);
      if (model && !seen.has(model.id)) {
        seen.add(model.id);
        models.push(model);
      }
    }
    return models;
  }

  async function catalogFor(backend, ctx) {
    const cacheable = !backend.ephemeral;
    const hit = cacheable ? catalogCache.get(backend.id) : undefined;
    const age = hit ? ctx.now() - hit.at : Infinity;
    if (hit && age < (hit.failedAt ? FAILED_CATALOG_TTL_MS : catalogTtlMs)) return hit.models;
    try {
      const models = await fetchBackendCatalog(backend, ctx);
      if (cacheable) catalogCache.set(backend.id, { at: ctx.now(), models });
      return models;
    } catch (error) {
      const failedAt = {
        at: ctx.now(),
        models: hit?.models || [],
        failedAt: true,
        error: truncate(error?.message || String(error), 200),
      };
      if (cacheable) catalogCache.set(backend.id, failedAt);
      return failedAt.models;
    }
  }

  async function loadCatalog(ctx) {
    const enabled = backends.filter(
      (backend) => backend.catalog !== false && (isConfigured(backend, ctx) || backend.catalogWithoutAuth === true),
    );
    // Imported providers are per-request, never part of the cached catalog.
    if (ctx.provider) {
      const imported = importedBackend(ctx.provider);
      if (imported) enabled.push(imported);
    }
    const lists = await Promise.all(enabled.map((backend) => catalogFor(backend, ctx)));
    return lists.flat();
  }

  async function autoCandidates(ctx) {
    const out = [];
    const hf = backendById.get("hf");
    if (hf && isConfigured(hf, ctx)) {
      if (hf.defaultModel) {
        out.push({ backend: hf, model: hf.defaultModel });
      } else {
        const list = await catalogFor(hf, ctx);
        const pick = list.find((model) => model.reasoning_mandatory !== true) || list[0];
        if (pick) out.push({ backend: hf, model: pick.id });
      }
    }
    for (const backend of backends) {
      if (backend === hf || !isConfigured(backend, ctx)) continue;
      if (backend.defaultModel) {
        out.push({ backend, model: backend.defaultModel });
        continue;
      }
      const list = await catalogFor(backend, ctx);
      if (list[0]) out.push({ backend, model: list[0].id });
    }
    return out;
  }

  // A prefix pins the backend: hf:org/repo, or pool:local:name. `local:` by itself is a
  // model namespace for self-imported models, not a backend hint.
  function hintBackend(model) {
    if (/^local:/i.test(model)) return null;
    const match = /^([a-z][a-z0-9_-]*):(.+)$/i.exec(model);
    if (!match) return null;
    const backendId = match[1].toLowerCase();
    if (!backendById.has(backendId)) return null;
    return { backendId, model: match[2].trim() };
  }

  function notConfiguredError(backend) {
    const message =
      backend.id === "hf"
        ? "Hugging Face is not connected on this Nitrogen Cloud server. Set HF_TOKEN on the server, or add your Hugging Face token in Nitrogen so the app sends it with your request."
        : `${backend.name} is not configured on this Nitrogen Cloud server.`;
    return {
      status: 503,
      type: "upstream_error",
      code: "backend_not_configured",
      message,
    };
  }

  async function resolveCandidates(requested, ctx) {
    const model = requested.trim();
    if (!model || /^(nitrogen-auto|auto|nitrogen-cloud)$/i.test(model)) {
      const candidates = await autoCandidates(ctx);
      if (!candidates.length) {
        return {
          error: {
            status: 503,
            type: "upstream_error",
            code: "no_backend",
            message:
              "Nitrogen Cloud has no connected model host yet. Hugging Face needs a token (set HF_TOKEN on the server, or add your Hugging Face token in Nitrogen), and self-imported models need at least one Nitrogen pool URL (NITROGEN_CLOUD_POOL_URLS).",
          },
        };
      }
      return { kind: "auto", candidates };
    }

    // Imported providers: imported:<preset>:<upstream-model>. The preset is fixed by
    // the server allowlist, and the request must carry the matching provider header.
    const importedMatch = /^imported:([a-z0-9-]{1,40}):(.+)$/i.exec(model);
    if (importedMatch) {
      const presetId = importedMatch[1].toLowerCase();
      const upstreamModel = importedMatch[2].trim();
      const definition = Object.prototype.hasOwnProperty.call(PROVIDER_PRESETS, presetId) ? PROVIDER_PRESETS[presetId] : null;
      if (!definition) {
        return {
          error: {
            status: 400,
            type: "invalid_request_error",
            code: "unknown_provider",
            message: `Unknown provider preset “${presetId}”.`,
          },
        };
      }
      if (!upstreamModel || /[\u0000-\u001f\u007f]/.test(upstreamModel)) {
        return { error: { status: 400, type: "invalid_request_error", message: "The imported model id is not valid." } };
      }
      if (!ctx.provider || ctx.provider.preset !== presetId) {
        return {
          error: {
            status: 400,
            type: "invalid_request_error",
            code: "provider_not_configured",
            message: `${definition.name} is not connected to this request. Import it in Nitrogen, then choose its model again.`,
          },
        };
      }
      if (definition.requiresKey && !ctx.provider.apiKey) {
        return {
          error: {
            status: 400,
            type: "invalid_request_error",
            code: "provider_key_required",
            message: `${definition.name} needs an API key. Import it in Nitrogen first.`,
          },
        };
      }
      const reason = nonChatModelReason(upstreamModel) || (NON_CHAT_ID.test(upstreamModel) ? "non-chat" : null);
      if (reason) {
        return {
          error: {
            status: 400,
            type: "invalid_request_error",
            code: "model_not_chat",
            message: nonChatMessage(upstreamModel, reason),
          },
        };
      }
      const backend = importedBackend(ctx.provider);
      return { kind: "pinned", candidates: [{ backend, model: upstreamModel }] };
    }

    const hinted = hintBackend(model);
    if (hinted) {
      const backend = backendById.get(hinted.backendId);
      if (!backend) {
        return {
          error: {
            status: 400,
            type: "invalid_request_error",
            message: `Unknown model backend “${hinted.backendId}”.`,
          },
        };
      }
      if (!hinted.model) {
        return {
          error: { status: 400, type: "invalid_request_error", message: "The backend prefix needs a model id." },
        };
      }
      if (hinted.backendId === "hfspace" && hinted.model !== HF_SPACE_MODEL) {
        return {
          error: {
            status: 400,
            type: "invalid_request_error",
            code: "model_not_found",
            message: `The free Hugging Face Spaces route serves only ${HF_SPACE_CATALOG_ID}.`,
          },
        };
      }
      const hintedNonChat = nonChatModelReason(hinted.model);
      if (hintedNonChat) {
        return {
          error: {
            status: 400,
            type: "invalid_request_error",
            code: "model_not_chat",
            message: nonChatMessage(hinted.model, hintedNonChat),
          },
        };
      }
      if (isRepoId(hinted.model)) {
        const hintedMeta = await hfRepoNonChatReason(hinted.model, ctx);
        if (hintedMeta) {
          return {
            error: {
              status: 400,
              type: "invalid_request_error",
              code: "model_not_chat",
              message: nonChatMessage(hinted.model, hintedMeta),
            },
          };
        }
      }
      if (!isConfigured(backend, ctx)) {
        return { error: notConfiguredError(backend) };
      }
      return { kind: "pinned", candidates: [{ backend, model: hinted.model }] };
    }

    const directNonChat = nonChatModelReason(model);
    if (directNonChat) {
      return {
        error: {
          status: 400,
          type: "invalid_request_error",
          code: "model_not_chat",
          message: nonChatMessage(model, directNonChat),
        },
      };
    }

    const catalog = await loadCatalog(ctx);
    const candidates = [];
    const seen = new Set();
    const add = (backend, candidateModel) => {
      if (!backend) return;
      const key = `${backend.id}\u0000${candidateModel}`;
      if (seen.has(key)) return;
      seen.add(key);
      candidates.push({ backend, model: candidateModel });
    };

    const hf = backendById.get("hf");
    const hfConfigured = Boolean(hf && isConfigured(hf, ctx));
    const isRepo = isRepoId(model);
    // `local:` is the namespace of self-imported pool models. A local:<name> request must
    // use pool hosts only: a hosted model with the same normalized name must not race or
    // act as failover for the user's own file.
    const localRequested = /^local:/i.test(model);
    const poolOnly = (entry) => !localRequested || entry.id.toLowerCase().startsWith("local:");
    const exact = catalog.filter((entry) => entry.id === model && poolOnly(entry));
    // Append normalized copies even after an exact match, so another hosted copy is a failover.
    const needle = normalizeModelName(model);
    const normalized =
      needle.length >= 6 ? catalog.filter((entry) => normalizeModelName(entry.id) === needle && poolOnly(entry)) : [];
    const hasHosted = exact.length > 0 || normalized.length > 0;

    // Unknown repo ids are classified from public Hugging Face metadata, so an embedding
    // model gets a clear "not a chat model" error instead of setup advice.
    if (isRepo && !hasHosted) {
      const metaReason = await hfRepoNonChatReason(model, ctx);
      if (metaReason) {
        return {
          error: {
            status: 400,
            type: "invalid_request_error",
            code: "model_not_chat",
            message: nonChatMessage(model, metaReason),
          },
        };
      }
    }

    if (hfConfigured && isRepo) add(hf, model);
    for (const entry of exact) {
      const backend = backendById.get(entry.provider);
      if (backend && isConfigured(backend, ctx)) add(backend, entry.id);
    }
    for (const entry of normalized) {
      const backend = backendById.get(entry.provider);
      if (backend && isConfigured(backend, ctx)) add(backend, entry.id);
    }

    if (!candidates.length) {
      const suggestions = suggestHosted(
        catalog.map((entry) => entry.id),
        model,
      );
      const hint = suggestions.length ? ` Closest models in the catalog: ${suggestions.join(", ")}.` : "";
      if (isRepo && !hfConfigured && hf) {
        return { error: { ...notConfiguredError(hf), message: `${notConfiguredError(hf).message}${hint}` } };
      }
      return {
        error: {
          status: 404,
          type: "model_not_found",
          message:
            `Nitrogen Cloud has no route for “${model}” right now. It serves Hugging Face models through Hugging Face Inference Providers and a free Hugging Face Spaces quota, providers imported in Nitrogen, and self-imported models shared by Nitrogen apps in the pool. ` +
            `Pick a model from the cloud list, or use “nitrogen-auto”.${hint}`,
        },
      };
    }
    return { kind: "named", candidates };
  }

  function spaceMessageText(messages) {
    const list = Array.isArray(messages) ? messages : [];
    const textOf = (m) => {
      if (typeof m?.content === "string") return m.content;
      if (Array.isArray(m?.content)) {
        return m.content
          .map((part) => (typeof part === "string" ? part : typeof part?.text === "string" ? part.text : ""))
          .join("");
      }
      return "";
    };
    const system = list
      .filter((m) => m?.role === "system")
      .map(textOf)
      .filter((text) => text.trim())
      .join("\n")
      .trim()
      .slice(0, 4000);
    const usable = list.filter((m) => m?.role === "user" || m?.role === "assistant" || m?.role === "tool");
    let input = "";
    let history = [];
    if (usable.length) {
      const last = usable[usable.length - 1];
      const lastText = textOf(last).trim();
      if (last.role === "user" && lastText) {
        input = lastText.slice(0, 8000);
        history = usable.slice(0, -1);
      } else if (last.role === "tool") {
        input = `Tool result:\n${lastText.slice(0, 6000)}`;
        history = usable.slice(0, -1);
      } else {
        let index = -1;
        for (let i = usable.length - 1; i >= 0; i -= 1) {
          if (usable[i].role === "user" && textOf(usable[i]).trim()) {
            index = i;
            break;
          }
        }
        if (index >= 0) {
          input = textOf(usable[index]).trim().slice(0, 8000);
          history = usable.slice(0, index);
        }
      }
    }
    return {
      input: input || "Hello",
      history: history
        .slice(-12)
        .map((m) => ({
          role: m.role === "user" || m.role === "tool" ? "user" : "assistant",
          content: `${m.role === "tool" ? "Tool result:\n" : ""}${textOf(m).slice(0, 2000)}`,
        }))
        .filter((m) => m.content.trim()),
      system: system || "You are a helpful assistant. Reply briefly and clearly.",
    };
  }

  function cleanSpaceText(raw) {
    const text = typeof raw === "string" ? raw : "";
    return text.replace(/^\s*<details[\s\S]*?<\/details>\s*/i, "").trim();
  }

  function spaceFailure(status, raw) {
    const detail = extractUpstreamError(raw);
    if (status === 429 || /quota|zero.?gpu|gpu.*(?:limit|exceed)|too many requests/i.test(detail)) {
      return "Hugging Face Spaces free quota is used up or busy. Wait for the daily reset, or use another model or the local engine.";
    }
    return detail && detail !== "empty error response"
      ? `Hugging Face Spaces (free quota): ${detail}`
      : `Hugging Face Spaces (free quota): HTTP ${status}`;
  }

  // Free Hugging Face route: submit a chat call to a public Space's Gradio queue API
  // using the caller's Hugging Face token (X-HF-Authorization) when present, then read
  // the SSE result and return it in OpenAI shape. The Space hides its reasoning inside
  // a leading <details> block; only the final answer is returned.
  async function tryHfSpaceCandidate(candidate, chatBody, res, ctx, canFailover, gate) {
    const backend = candidate.backend;
    const controller = new AbortController();
    if (gate) gate.controllers.add(controller);
    let clientClosed = false;
    const onClose = () => {
      if (!res.writableEnded) {
        clientClosed = true;
        controller.abort();
      }
    };
    res.on("close", onClose);
    const cleanup = () => {
      res.off("close", onClose);
      if (gate) gate.controllers.delete(controller);
    };
    const redact = (message) => redactSecrets(message, ctx, backend);
    const fail = (status, message, failover, type = "upstream_error", retryAfter) => {
      cleanup();
      return {
        committed: false,
        failover: canFailover && failover && !clientClosed,
        status: clientClosed ? 499 : status,
        type,
        message: redact(message),
        retryAfter,
      };
    };
    const base = trimBase(backend.baseUrl);
    const authHeaders = { accept: "application/json" };
    if (ctx.hfToken) authHeaders["x-hf-authorization"] = `Bearer ${ctx.hfToken}`;
    let totalTimer = null;
    let reader = null;
    try {
      totalTimer = setTimeout(() => controller.abort(), HF_SPACE_TIMEOUT_MS);
      const prompt = spaceMessageText(chatBody.messages);
      const rawMax = Number(chatBody.max_tokens ?? chatBody.max_completion_tokens);
      const maxTokens = Number.isFinite(rawMax) && rawMax > 0 ? Math.min(2048, Math.max(64, Math.floor(rawMax))) : 512;
      const rawTemperature = Number(chatBody.temperature);
      const temperature = Number.isFinite(rawTemperature) ? Math.min(1.5, Math.max(0.1, rawTemperature)) : 0.4;
      const rawTopP = Number(chatBody.top_p);
      const topP = Number.isFinite(rawTopP) ? Math.min(0.95, Math.max(0.05, rawTopP)) : 0.9;
      const submittedResponse = await ctx.fetch(joinUrl(base, HF_SPACE_SUBMIT_PATH), {
        method: "POST",
        headers: { ...authHeaders, "content-type": "application/json" },
        body: JSON.stringify({ data: [prompt.input, prompt.history, maxTokens, prompt.system, temperature, topP, 50, 1.0] }),
        signal: controller.signal,
      });
      if (!submittedResponse.ok) {
        const text = await safeResponseText(submittedResponse, MAX_ERROR_BYTES);
        const quota = submittedResponse.status === 429 || /quota|zero.?gpu|too many requests/i.test(text);
        return fail(
          quota ? 429 : submittedResponse.status,
          spaceFailure(quota ? 429 : submittedResponse.status, text),
          quota || isFailoverStatus(submittedResponse.status),
          quota || submittedResponse.status === 429 ? "rate_limit_error" : errorTypeForStatus(submittedResponse.status),
          retryAfterSafe(submittedResponse.headers.get("retry-after")),
        );
      }
      const submitted = await submittedResponse.json().catch(() => null);
      const eventId = typeof submitted?.event_id === "string" ? submitted.event_id.trim() : "";
      if (!/^[A-Za-z0-9_-]{1,120}$/.test(eventId)) {
        return fail(502, "Hugging Face Spaces (free quota) did not return a job id.", true);
      }
      const poll = await ctx.fetch(joinUrl(base, `${HF_SPACE_SUBMIT_PATH}/${eventId}`), {
        method: "GET",
        headers: { ...authHeaders, accept: "text/event-stream" },
        signal: controller.signal,
      });
      if (!poll.ok) {
        const text = await safeResponseText(poll, MAX_ERROR_BYTES);
        const quota = poll.status === 429 || /quota|zero.?gpu|too many requests/i.test(text);
        return fail(
          quota ? 429 : poll.status,
          spaceFailure(quota ? 429 : poll.status, text),
          quota || isFailoverStatus(poll.status),
          quota || poll.status === 429 ? "rate_limit_error" : errorTypeForStatus(poll.status),
          retryAfterSafe(poll.headers.get("retry-after")),
        );
      }
      reader = poll.body ? poll.body.getReader() : null;
      if (!reader) return fail(502, "Hugging Face Spaces (free quota) returned an empty response.", true);
      const decoder = new TextDecoder();
      let buffer = "";
      let eventName = "";
      let dataLines = [];
      let lastText = "";
      let finalText = "";
      let terminal = false;
      let streamError = "";
      let totalBytes = 0;
      const dispatch = () => {
        const raw = dataLines.join("\n").trim();
        const name = eventName;
        dataLines = [];
        eventName = "";
        if (!raw) return;
        if (name === "error") {
          terminal = true;
          streamError = extractUpstreamError(raw);
          return;
        }
        let data;
        try {
          data = JSON.parse(raw);
        } catch {
          return;
        }
        if (Array.isArray(data) && typeof data[0] === "string") {
          lastText = data[0];
          if (name === "complete") {
            finalText = data[0];
            terminal = true;
          }
        }
      };
      const handleLine = (rawLine) => {
        const line = rawLine.replace(/\r$/, "");
        if (!line) {
          dispatch();
          return;
        }
        if (line.startsWith(":")) return;
        if (line.startsWith("event:")) {
          eventName = line.slice(6).trim();
          return;
        }
        if (line.startsWith("data:")) dataLines.push(line.slice(5).trimStart());
      };
      try {
        while (!terminal) {
          if (clientClosed) return fail(499, "client closed the request", false);
          const { value, done } = await reader.read();
          if (done) break;
          if (!value?.byteLength) continue;
          totalBytes += value.byteLength;
          if (totalBytes > HF_SPACE_MAX_BYTES) {
            streamError = "Space response was too large.";
            break;
          }
          buffer += decoder.decode(value, { stream: true });
          let index;
          while ((index = buffer.indexOf("\n")) >= 0) {
            const line = buffer.slice(0, index);
            buffer = buffer.slice(index + 1);
            handleLine(line);
            if (terminal) break;
          }
        }
        if (!terminal && buffer.trim()) handleLine(buffer);
        if (!terminal && dataLines.length) dispatch();
      } finally {
        try {
          await reader.cancel();
        } catch {
          // Stream already closed.
        }
      }
      if (streamError) return fail(502, `Hugging Face Spaces (free quota): ${streamError}`, true);
      if (!terminal) return fail(502, "Hugging Face Spaces (free quota) ended before the reply was complete.", true);
      const text = cleanSpaceText(finalText || lastText);
      if (!text) return fail(502, "Hugging Face Spaces (free quota) returned an empty reply.", true);
      if (gate && !gate.claim(controller)) return { committed: false, superseded: true };
      const created = Math.floor(ctx.now() / 1000);
      const id = `chatcmpl-hfspace-${created}`;
      res.statusCode = 200;
      res.setHeader("cache-control", "no-store");
      res.setHeader("x-nitrogen-backend", headerSafe(backend.id, 64));
      res.setHeader("x-nitrogen-model", headerSafe(HF_SPACE_CATALOG_ID));
      if (chatBody.stream) {
        res.setHeader("content-type", "text/event-stream; charset=utf-8");
        if (typeof res.flushHeaders === "function") res.flushHeaders();
        const frame = (delta, finish) =>
          `data: ${JSON.stringify({ id, object: "chat.completion.chunk", created, model: HF_SPACE_CATALOG_ID, choices: [{ index: 0, delta, finish_reason: finish }] })}\n\n`;
        res.write(frame({ role: "assistant", content: text }, null));
        res.write(frame({}, "stop"));
        res.write("data: [DONE]\n\n");
        res.end();
      } else {
        sendJson(res, 200, {
          id,
          object: "chat.completion",
          created,
          model: HF_SPACE_CATALOG_ID,
          choices: [{ index: 0, message: { role: "assistant", content: text }, finish_reason: "stop" }],
        });
      }
      return { committed: true };
    } catch (error) {
      if (clientClosed) return { committed: false, failover: false, status: 499, message: "client closed the request" };
      const timedOut = controller.signal.aborted && !gate?.claimed;
      const source = String(error?.message || error);
      const quota = /quota|zero.?gpu|too many requests/i.test(source);
      return fail(
        timedOut ? 504 : quota ? 429 : 502,
        timedOut ? "Hugging Face Spaces (free quota) timed out." : spaceFailure(quota ? 429 : 502, source),
        true,
        quota ? "rate_limit_error" : "upstream_error",
      );
    } finally {
      if (totalTimer) clearTimeout(totalTimer);
      cleanup();
    }
  }

  async function tryCandidate(candidate, chatBody, res, ctx, canFailover, gate) {
    const { backend, model } = candidate;
    if (backend.kind === "hfspace") return tryHfSpaceCandidate(candidate, chatBody, res, ctx, canFailover, gate);
    const base = trimBase(backend.baseUrl);
    if (!base) {
      return {
        committed: false,
        failover: canFailover,
        status: 502,
        type: "upstream_error",
        message: `${backend.name} has no base URL configured.`,
      };
    }
    const controller = new AbortController();
    if (gate) gate.controllers.add(controller);
    let clientClosed = false;
    const onClose = () => {
      if (!res.writableEnded) {
        clientClosed = true;
        controller.abort();
      }
    };
    res.on("close", onClose);
    const cleanup = () => {
      res.off("close", onClose);
      if (gate) gate.controllers.delete(controller);
    };
    const headers = {
      "content-type": "application/json",
      accept: chatBody.stream ? "text/event-stream" : "application/json",
    };
    const token = backendAuth(backend, ctx);
    if (token) headers.authorization = `Bearer ${token}`;
    const upstreamBody = { ...chatBody, model };
    const redact = (message) => redactSecrets(message, ctx, backend);

    let response;
    const headerTimer = setTimeout(() => controller.abort(), ctx.headerTimeoutMs);
    try {
      response = await ctx.fetch(joinUrl(base, backend.chatPath || "/chat/completions"), {
        method: "POST",
        headers,
        body: JSON.stringify(upstreamBody),
        signal: controller.signal,
      });
      clearTimeout(headerTimer);
    } catch (error) {
      clearTimeout(headerTimer);
      cleanup();
      const timedOut = !clientClosed && !gate?.claimed && controller.signal.aborted;
      return {
        committed: false,
        failover: canFailover && !clientClosed,
        status: clientClosed ? 499 : timedOut ? 504 : 502,
        type: "upstream_error",
        message: clientClosed
          ? "client closed the request"
          : timedOut
            ? `${backend.name} did not answer within ${Math.max(1, Math.round(ctx.headerTimeoutMs / 1000))} seconds`
            : redact(`${backend.name} request failed: ${error?.message || error}`),
      };
    }

    if (!response.ok) {
      const text = await safeResponseText(response, MAX_ERROR_BYTES);
      cleanup();
      const status = response.status;
      let message = redact(`${backend.name}: ${extractUpstreamError(text)}`);
      if (backend.id === "hf" && status === 401) {
        message = "Hugging Face rejected the token (401). Check that the Hugging Face token is valid and can use Inference Providers.";
      }
      return {
        committed: false,
        failover: canFailover && isFailoverStatus(status),
        status,
        type: errorTypeForStatus(status),
        message,
        retryAfter: retryAfterSafe(response.headers.get("retry-after")),
      };
    }

    // From here on the upstream accepted the request. In a race, wait for real
    // output before claiming the client: an upstream that answers 200 with only SSE
    // comment keep-alives must not beat a copy that actually starts writing. The
    // others are aborted when one claims.
    const contentType =
      response.headers.get("content-type") ||
      (chatBody.stream ? "text/event-stream; charset=utf-8" : "application/json; charset=utf-8");
    const isSse = String(contentType).toLowerCase().includes("text/event-stream");
    const reader = response.body ? response.body.getReader() : null;
    const pending = [];
    if (gate) {
      try {
        while (reader && !responseHasContent(Buffer.concat(pending), isSse)) {
          const { value, done } = await readWithIdleTimeout(reader, ctx.idleTimeoutMs, controller);
          if (done) break;
          if (value?.byteLength) pending.push(Buffer.from(value.buffer, value.byteOffset, value.byteLength));
        }
      } catch (error) {
        cleanup();
        return {
          committed: false,
          failover: canFailover && !clientClosed,
          status: clientClosed ? 499 : 502,
          type: "upstream_error",
          message: redact(`${backend.name} stream interrupted: ${error?.message || error}`),
        };
      }
      if (!responseHasContent(Buffer.concat(pending), isSse)) {
        cleanup();
        try {
          await reader?.cancel();
        } catch {
          // Body already closed.
        }
        return {
          committed: false,
          failover: canFailover,
          status: 502,
          type: "upstream_error",
          message: `${backend.name} ended the response without content.`,
        };
      }
      if (!gate.claim(controller)) {
        cleanup();
        try {
          await response.body?.cancel();
        } catch {
          // Body already closed.
        }
        return { committed: false, superseded: true };
      }
    }
    try {
      res.statusCode = 200;
      res.setHeader("content-type", contentType);
      res.setHeader("cache-control", "no-store");
      res.setHeader("x-nitrogen-backend", headerSafe(backend.id, 64));
      res.setHeader("x-nitrogen-model", headerSafe(model));
      if (typeof res.flushHeaders === "function") res.flushHeaders();
      for (const chunk of pending) {
        if (res.writableEnded) {
          controller.abort();
          break;
        }
        if (!res.write(chunk)) await waitForDrain(res);
      }
      if (reader && !res.writableEnded) {
        try {
          while (true) {
            const { value, done } = await readWithIdleTimeout(reader, ctx.idleTimeoutMs, controller);
            if (done) break;
            if (value?.byteLength) {
              if (res.writableEnded) {
                controller.abort();
                break;
              }
              if (!res.write(Buffer.from(value.buffer, value.byteOffset, value.byteLength))) {
                await waitForDrain(res);
              }
            }
          }
        } catch (error) {
          if (!clientClosed && !res.writableEnded) {
            const message = redact(`${backend.name} stream interrupted: ${error?.message || error}`);
            const type = String(res.getHeader("content-type") || "");
            if (type.includes("text/event-stream")) {
              res.write(
                `data: ${JSON.stringify({ error: { message, type: "upstream_error", code: "upstream_error" } })}\n\n` +
                  "data: [DONE]\n\n",
              );
            }
          }
        } finally {
          try {
            reader.releaseLock();
          } catch {
            // Reader already released.
          }
        }
      }
      if (!res.writableEnded) res.end();
      return { committed: true };
    } finally {
      cleanup();
    }
  }

  async function runAutoRace(candidates, chatBody, res, ctx) {
    const gate = createGate();
    const failures = [];
    const results = [];
    const inflight = new Map();
    let next = 0;
    let seq = 0;
    let notify = null;
    const wake = () => {
      if (notify) {
        const fn = notify;
        notify = null;
        fn();
      }
    };
    const launch = () => {
      if (gate.claimed || next >= candidates.length) return false;
      const candidate = candidates[next++];
      const id = seq++;
      const promise = tryCandidate(candidate, chatBody, res, ctx, true, gate)
        .catch((error) => ({
          committed: false,
          failover: true,
          status: 502,
          type: "upstream_error",
          message: redactSecrets(`${candidate.backend.name} request failed: ${error?.message || error}`, ctx, candidate.backend),
        }))
        .then((outcome) => {
          inflight.delete(id);
          if (!outcome.committed && !outcome.superseded && !gate.claimed) results.push(outcome);
          wake();
          return outcome;
        });
      inflight.set(id, promise);
      return true;
    };

    launch();
    while (!gate.claimed) {
      while (results.length > 0 && !gate.claimed) {
        const failure = results.shift();
        failures.push(failure);
        if (!failure.failover) {
          gate.abortAll();
          await Promise.allSettled([...inflight.values()]);
          return { committed: false, failures };
        }
        launch();
      }
      if (gate.claimed) break;
      if (inflight.size === 0) {
        if (next >= candidates.length) break;
        launch();
        continue;
      }
      // Wait for any attempt to settle, or start the next backend early when the
      // current ones are slow to answer headers (hedging).
      await new Promise((resolve) => {
        let timer = null;
        let settled = false;
        const finish = () => {
          if (settled) return;
          settled = true;
          if (timer) clearTimeout(timer);
          if (notify === finish) notify = null;
          resolve();
        };
        notify = finish;
        if (next < candidates.length) {
          timer = setTimeout(() => {
            if (settled) return;
            if (!gate.claimed) launch();
            finish();
          }, ctx.hedgeDelayMs);
        }
      });
    }
    if (gate.claimed) {
      await Promise.allSettled([...inflight.values()]);
      return { committed: true, failures };
    }
    return { committed: false, failures };
  }

  async function handleModels(res, ctx) {
    const merged = await loadCatalog(ctx);
    const seen = new Set();
    const data = [];
    for (const model of merged) {
      if (seen.has(model.id)) continue;
      seen.add(model.id);
      data.push(model);
    }
    sendJson(res, 200, { object: "list", data });
  }

  function health(ctx) {
    return {
      ok: true,
      service: "nitrogen-cloud",
      version: VERSION,
      time: new Date(ctx.now()).toISOString(),
      endpoints: ["/health", "/v1/models", "/v1/chat/completions"],
      backends: backends.map((backend) => {
        const hit = catalogCache.get(backend.id);
        return {
          id: backend.id,
          name: backend.name,
          configured: isConfigured(backend, ctx),
          auto: backend.autoEligible === true,
          models_cached: backend.catalog === false ? null : hit?.models?.length ?? null,
          catalog_ok: backend.catalog === false ? null : hit ? !hit.failedAt : null,
          // Why the last catalog fetch failed, e.g. "HTTP 404" for a pool base URL without /v1.
          // The fetch error is truncated; it never contains keys or tokens.
          catalog_error: backend.catalog === false || !hit?.failedAt ? null : hit.error || "catalog fetch failed",
        };
      }),
    };
  }

  return async function handler(req, res) {
    setCors(req, res, env);
    const url = new URL(req.url || "/", "http://localhost");
    const path = url.pathname.replace(/\/+$/, "") || "/";

    if (req.method === "OPTIONS") {
      res.statusCode = 204;
      res.end();
      return;
    }
    if (req.method === "GET" && path === "/health") {
      sendJson(res, 200, health(contextFor(req, null)));
      return;
    }
    if (req.method === "GET" && path === "/") {
      sendJson(res, 200, {
        name: "Nitrogen Cloud",
        version: VERSION,
        endpoints: ["/health", "/v1/models", "/v1/chat/completions"],
      });
      return;
    }

    const knownRoute =
      (req.method === "GET" && path === "/v1/models") ||
      (req.method === "POST" && path === "/v1/chat/completions");
    if (!knownRoute) {
      sendError(res, 404, "Not found. Endpoints: GET /health, GET /v1/models, POST /v1/chat/completions.", "not_found");
      return;
    }

    const requiredKey = (env.NITROGEN_CLOUD_KEY || "").trim();
    if (requiredKey && !authorized(req, requiredKey)) {
      sendError(res, 401, "Unauthorized: send Authorization: Bearer <NITROGEN_CLOUD_KEY>.", "authentication_error");
      return;
    }

    const rawHfHeader = headerValue(req, "x-hf-token");
    const hfToken = validHfToken(rawHfHeader);
    if (rawHfHeader.trim() && !hfToken) {
      sendError(
        res,
        400,
        "The x-hf-token header must be a Hugging Face token (8–256 visible ASCII characters).",
        "invalid_request_error",
        "invalid_hf_token",
      );
      return;
    }
    const parsedProvider = parseProviderHeader(headerValue(req, PROVIDER_HEADER));
    if (!parsedProvider.ok) {
      sendError(
        res,
        parsedProvider.status || 400,
        parsedProvider.message,
        "invalid_request_error",
        parsedProvider.code || "invalid_provider",
      );
      return;
    }
    const ctx = contextFor(req, hfToken, parsedProvider.provider);

    if (req.method === "GET" && path === "/v1/models") {
      await handleModels(res, ctx);
      return;
    }

    let chatBody;
    try {
      chatBody = await parseChatBody(req, ctx);
    } catch (error) {
      if (!res.writableEnded) {
        sendError(res, error.status || 400, error.message || "Invalid request.", error.type || "invalid_request_error");
      }
      return;
    }
    const resolved = await resolveCandidates(chatBody.model, ctx);
    if (resolved.error) {
      sendError(res, resolved.error.status, resolved.error.message, resolved.error.type, resolved.error.code);
      return;
    }
    let failures = [];
    if (resolved.kind === "auto" || resolved.candidates.length > 1) {
      // Auto routes and named models with several hosted copies race in parallel:
      // the first upstream to write real content wins and the rest are aborted.
      const race = await runAutoRace(resolved.candidates, chatBody, res, ctx);
      if (race.committed) return;
      failures = race.failures;
    } else {
      const outcome = await tryCandidate(resolved.candidates[0], chatBody, res, ctx, false);
      if (outcome.committed) return;
      failures.push(outcome);
      if (!outcome.failover) {
        const retryAfter = retryAfterSafe(outcome.retryAfter);
        if (retryAfter) res.setHeader("retry-after", retryAfter);
        sendError(res, outcome.status, outcome.message, outcome.type);
        return;
      }
    }
    const last = failures[failures.length - 1];
    const rateLimited = failures.find((failure) => failure.status === 429);
    const status = rateLimited ? 429 : last?.status >= 400 && last.status <= 599 ? last.status : 502;
    const detail = failures.map((failure) => failure.message).join(" | ");
    const retryAfter = retryAfterSafe(failures.map((failure) => failure.retryAfter).filter(Boolean).pop());
    if (retryAfter) res.setHeader("retry-after", retryAfter);
    sendError(
      res,
      status,
      resolved.kind === "auto" ? `All ${failures.length} Nitrogen Cloud backends failed. ${detail}` : detail,
      status === 429 ? "rate_limit_error" : errorTypeForStatus(status),
    );
  };
}
