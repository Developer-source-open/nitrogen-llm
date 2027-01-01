import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import http from "node:http";
import { test } from "node:test";

import {
  EMBEDDING_PIPELINE_TAGS,
  NON_CHAT_PIPELINE_TAGS,
  PROVIDER_PRESETS,
  createCloudHandler,
  defaultBackends,
  hfNonChatReason,
  isHfChatModel,
  isPoolChatModel,
  nonChatModelReason,
  normalizeModelName,
  parseProviderHeader,
  suggestHosted,
  validHfToken,
  validProviderKey,
} from "../src/cloud.mjs";

async function spawnUpstream(handler) {
  const requests = [];
  const server = http.createServer(async (req, res) => {
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const raw = Buffer.concat(chunks).toString("utf8");
    let body = null;
    try {
      body = raw ? JSON.parse(raw) : null;
    } catch {
      body = null;
    }
    const record = { method: req.method, url: req.url, headers: req.headers, body, raw };
    requests.push(record);
    await handler(req, res, record);
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address();
  return {
    base: `http://127.0.0.1:${port}/v1`,
    requests,
    close: () => new Promise((resolve) => server.close(resolve)),
  };
}

const defaultFetch = globalThis.fetch.bind(globalThis);

// Unit tests stay offline: unknown repo ids get a 404 from a fake Hugging Face metadata API.
async function noHfMetadata(url, init) {
  if (String(url).startsWith("https://huggingface.co/api/models/")) {
    return new Response(JSON.stringify({ error: "Repository not found" }), {
      status: 404,
      headers: { "content-type": "application/json" },
    });
  }
  return defaultFetch(url, init);
}

async function startCloud(options = {}) {
  const { fetchImpl = noHfMetadata, ...rest } = options;
  const handler = createCloudHandler({ fetchImpl, ...rest });
  const server = http.createServer((req, res) => {
    handler(req, res).catch((error) => {
      res.statusCode = 500;
      res.end(String(error));
    });
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address();
  return {
    base: `http://127.0.0.1:${port}`,
    close: () => new Promise((resolve) => server.close(resolve)),
  };
}

function json(res, status, payload, headers = {}) {
  res.writeHead(status, { "content-type": "application/json", ...headers });
  res.end(JSON.stringify(payload));
}

function sse(res, text) {
  res.writeHead(200, { "content-type": "text/event-stream; charset=utf-8" });
  res.write(`data: ${JSON.stringify({ choices: [{ delta: { content: text } }] })}\n\n`);
  res.end("data: [DONE]\n\n");
}

function modelsHandler(models) {
  return (req, res) => json(res, 200, { object: "list", data: models });
}

function backend(id, baseUrl, extra = {}) {
  return {
    id,
    name: `${id} backend`,
    baseUrl,
    defaultModel: `${id}-default`,
    ...extra,
  };
}

const userMessage = [{ role: "user", content: "Hello" }];

test("model name normalization matches owners, quant labels, and local model ids", () => {
  assert.equal(
    normalizeModelName("meta-llama/Llama-3.3-70B-Instruct"),
    normalizeModelName("meta/llama-3.3-70b"),
  );
  assert.equal(normalizeModelName("Qwen/Qwen3-32B"), normalizeModelName("alibaba/qwen-3-32b"));
  assert.equal(normalizeModelName("bartowski/Qwen2.5-1.5B-Instruct-GGUF"), "qwen2515b");
  assert.equal(normalizeModelName("koboldcpp/Llama-3.2-3B-Instruct-Q4_K_M"), "llama323b");
  assert.equal(normalizeModelName("deepseek/deepseek-v4:free"), "deepseekv4");
  assert.notEqual(normalizeModelName("umbrella/unique-model"), normalizeModelName("other/unique-model-2"));
  // An imatrix (.i1) tag must not stop a repo from matching a hosted copy of the same model.
  assert.equal(
    normalizeModelName("someorg/G4-MeroMero-26B-A4B-it-uncensored-heretic.i1-IQ4_XS"),
    normalizeModelName("someorg/G4-MeroMero-26B-A4B-it-uncensored-heretic-Q3_K_M.gguf"),
  );
  assert.equal(normalizeModelName("org/model.i1-Q4_K_M.gguf"), normalizeModelName("org/model"));
  // Self-imported pool models carry a `local:` namespace that is not part of the model name.
  assert.equal(normalizeModelName("local:my-model"), "mymodel");
  assert.equal(normalizeModelName("local:my-model"), normalizeModelName("org/my-model"));
});

test("default backends are Hugging Face, the pool, and the free Hugging Face Space", () => {
  const removed = [
    "kilo",
    "apiaifree",
    "apillmfree",
    "grex",
    "blockrun",
    "ovh",
    "aihorde",
    "vercel",
    "runner",
  ];
  const bare = defaultBackends({});
  assert.deepEqual(bare.map((b) => b.id), ["hf", "hfspace"]);
  assert.equal(bare[0].configured({ env: {}, hfToken: null }), false);
  assert.equal(bare[0].configured({ env: { HF_TOKEN: "hf_env_token_123456" }, hfToken: null }), true);
  assert.equal(bare[0].configured({ env: {}, hfToken: "hf_request_token_123456" }), true);
  assert.equal(bare[0].auth({ env: {}, hfToken: "hf_request_token_123456" }), "hf_request_token_123456");
  for (const id of removed) assert.ok(!bare.some((b) => b.id === id), `removed backend ${id} is still present`);
  assert.equal(bare[1].kind, "hfspace");
  assert.equal(bare[1].configured({ env: {}, hfToken: null }), true);
  assert.equal(bare[1].auth({ env: {}, hfToken: "hf_request_token_123456" }), null);
  assert.equal(bare[1].acceptModel({ id: "hfspace:gpt-oss-20b" }), true);
  assert.equal(bare[1].acceptModel({ id: "Qwen/Qwen3-8B" }), false);

  const withToken = defaultBackends({ HF_TOKEN: "hf_env_token_123456" });
  assert.equal(withToken[0].configured({ env: { HF_TOKEN: "hf_env_token_123456" }, hfToken: null }), true);

  const pooledEnv = {
    HF_TOKEN: "hf_env_token_123456",
    NITROGEN_CLOUD_POOL_URLS: "https://pool-a.example/v1, https://pool-b.example/v1/",
  };
  const pooled = defaultBackends(pooledEnv);
  assert.deepEqual(pooled.map((b) => b.id), ["hf", "pool", "pool-2", "hfspace"]);
  assert.equal(pooled[1].baseUrl, "https://pool-a.example/v1");
  assert.equal(pooled[2].baseUrl, "https://pool-b.example/v1");
  // Pool hosts are used only when the gateway itself is gated by NITROGEN_CLOUD_KEY.
  assert.equal(pooled[1].configured({ env: pooledEnv, hfToken: null }), false);
  assert.equal(pooled[1].configured({ env: { ...pooledEnv, NITROGEN_CLOUD_KEY: "gateway-secret-123456" }, hfToken: null }), true);
  // Pool catalog reads carry ?local=1 so a Nitrogen pool host skips its cloud catalog
  // instead of calling back into this gateway's /v1/models.
  assert.equal(pooled[1].modelsPath, "/models?local=1");
  assert.equal(pooled[2].modelsPath, "/models?local=1");
  assert.match(pooled[1].note, /The model file runs on the host that shares it/);
  assert.equal(pooled[1].acceptModel({ id: "local:my-model" }), true);
  assert.equal(pooled[1].acceptModel({ id: "local:My Fine-Tune" }), true);
  assert.equal(pooled[1].acceptModel({ id: "local:builtin" }), false);
  assert.equal(pooled[1].acceptModel({ id: "Qwen/Qwen3-8B" }), false);

  const runnerLegacy = defaultBackends({ NITROGEN_CLOUD_RUNNER_URL: "https://runner.example/v1" });
  assert.deepEqual(runnerLegacy.map((b) => b.id), ["hf", "pool", "hfspace"]);
  assert.equal(runnerLegacy[1].baseUrl, "https://runner.example/v1");

  const poolKeyed = defaultBackends({
    NITROGEN_CLOUD_POOL_URLS: "https://pool-a.example/v1",
    NITROGEN_CLOUD_POOL_KEY: "shared-secret",
  });
  assert.equal(poolKeyed[1].auth({ env: { NITROGEN_CLOUD_POOL_KEY: "shared-secret" } }), "shared-secret");
  // The free Space base URL can be pointed at a test server; no other extra backends appear.
  const spaceOverride = defaultBackends({ NITROGEN_CLOUD_HFSPACE_URL: "https://space.example/" });
  assert.equal(spaceOverride.find((b) => b.id === "hfspace").baseUrl, "https://space.example");
});

test("Hugging Face catalog and pool model filters", () => {
  const live = { id: "Qwen/Qwen3-8B", architecture: { output_modalities: ["text"] }, providers: [{ provider: "novita", status: "live" }] };
  const image = { id: "black-forest-labs/FLUX.1", architecture: { output_modalities: ["image"] }, providers: [{ status: "live" }] };
  const offline = { id: "org/offline-chat", providers: [{ provider: "x", status: "offline" }] };
  const embed = { id: "BAAI/bge-m3", providers: [{ status: "live" }] };
  const rerank = { id: "org/bge-reranker-v2", providers: [{ status: "live" }] };
  const plain = { id: "meta-llama/Llama-3.2-3B-Instruct" };
  assert.equal(isHfChatModel(live), true);
  assert.equal(isHfChatModel(plain), true);
  assert.equal(isHfChatModel(image), false);
  assert.equal(isHfChatModel(offline), false);
  assert.equal(isHfChatModel(embed), false);
  assert.equal(isHfChatModel(rerank), false);

  assert.equal(isPoolChatModel({ id: "local:my-finetune" }), true);
  assert.equal(isPoolChatModel({ id: "local:My Fine-Tune" }), true);
  assert.equal(isPoolChatModel({ id: "local:builtin" }), false);
  assert.equal(isPoolChatModel({ id: "local" }), false);
  assert.equal(isPoolChatModel({ id: "nitrogen-auto" }), false);
  assert.equal(isPoolChatModel({ id: "Qwen/Qwen3-8B" }), false);
  assert.equal(isPoolChatModel({ id: "local:my-embed-model" }), false);
});

test("pipeline tag lists match the Rust core list", () => {
  const rust = readFileSync(new URL("../../crates/types/src/lib.rs", import.meta.url), "utf8");
  const block = rust.match(/pub const NON_CHAT_PIPELINES: &\[&str\] = &\[([\s\S]*?)\];/);
  assert.ok(block, "NON_CHAT_PIPELINES block not found");
  const rustTags = [...block[1].matchAll(/"([a-z0-9-]+)"/g)].map((m) => m[1]);
  assert.deepEqual(rustTags, NON_CHAT_PIPELINE_TAGS);
  const emb = rust.match(/pub const EMBEDDING_PIPELINES: &\[&str\] = &\[([\s\S]*?)\];/);
  assert.ok(emb, "EMBEDDING_PIPELINES block not found");
  assert.deepEqual([...emb[1].matchAll(/"([a-z0-9-]+)"/g)].map((m) => m[1]), EMBEDDING_PIPELINE_TAGS);
});

test("embedding and other non-chat model names are recognized", () => {
  assert.equal(nonChatModelReason("BAAI/bge-large-en-v1.5"), "embedding");
  assert.equal(nonChatModelReason("sentence-transformers/all-MiniLM-L6-v2"), "embedding");
  assert.equal(nonChatModelReason("openai/text-embedding-3-small"), "embedding");
  assert.equal(nonChatModelReason("Qwen/Qwen3-Embedding-8B"), "embedding");
  assert.equal(nonChatModelReason("Qwen/Qwen2.5-Coder-7B"), null);
  assert.equal(nonChatModelReason("openai/whisper-large-v3"), "non-chat");
  assert.equal(nonChatModelReason("org/stable-diffusion-xl"), "non-chat");
  assert.equal(nonChatModelReason("org/cross-encoder-rerank"), "non-chat");
  assert.equal(nonChatModelReason("Qwen/Qwen3-8B"), null);
  assert.equal(nonChatModelReason("meta-llama/Llama-3.2-3B-Instruct"), null);
  assert.equal(hfNonChatReason({ pipeline_tag: "text-generation" }), null);
  assert.equal(hfNonChatReason({ pipeline_tag: "sentence-similarity" }), "embedding");
  assert.equal(hfNonChatReason({ pipeline_tag: "feature-extraction" }), "embedding");
  assert.equal(hfNonChatReason({ pipeline_tag: "text-to-speech" }), "non-chat");
  assert.equal(hfNonChatReason({ pipeline_tag: "text-ranking" }), "non-chat");
  assert.equal(hfNonChatReason({ library_name: "sentence-transformers" }), "embedding");
  assert.equal(hfNonChatReason({ tags: ["sentence-transformers"] }), "embedding");
  assert.equal(hfNonChatReason({ config: { architectures: ["BertForMaskedLM"] } }), "embedding");
  assert.equal(hfNonChatReason({ config: { architectures: ["Qwen3ForCausalLM"] } }), null);
  assert.equal(hfNonChatReason({ pipeline_tag: "text-classification" }), "non-chat");
  assert.equal(hfNonChatReason({ pipeline_tag: "automatic-speech-recognition" }), "non-chat");
  assert.equal(hfNonChatReason(null), null);
});

test("suggestHosted offers the nearest catalog models for an unknown request", () => {
  const models = [
    "Qwen/Qwen3-32B",
    "Qwen/Qwen3-8B",
    "meta-llama/Llama-3.2-3B-Instruct",
    "local:Qwen3-8B-uncensored",
    "org/phi-4",
  ];
  const out = suggestHosted(models, "AtomicChat/Qwen3-8B-Uncensored-GGUF");
  assert.ok(out.length >= 1 && out.length <= 3);
  // The local uncensored copy shares every word with the request, so it ranks first.
  assert.equal(out[0], "local:Qwen3-8B-uncensored");
  assert.ok(out.includes("Qwen/Qwen3-8B"));
  assert.ok(!out.includes("org/phi-4"));
  // Duplicate normalized ids are collapsed.
  const deduped = suggestHosted(["a/Qwen3-8B", "b/Qwen3-8B-Instruct"], "x/Qwen3-8B-GGUF");
  assert.equal(deduped.length, 1);
  assert.deepEqual(suggestHosted(models, "zzz"), []);
});

test("models endpoint merges Hugging Face and pool catalogs and removes duplicates", async () => {
  const hfUp = await spawnUpstream(
    modelsHandler([
      {
        id: "Qwen/Qwen3-8B",
        architecture: { output_modalities: ["text"] },
        providers: [
          { provider: "novita", status: "live", context_length: 65536, max_completion_tokens: 8192 },
          { provider: "together", status: "live", context_length: 32768, max_completion_tokens: 4096 },
        ],
      },
      { id: "BAAI/bge-m3", providers: [{ status: "live" }] },
      { id: "meta-llama/Llama-3.2-3B-Instruct", providers: [{ status: "live" }] },
      { id: "Qwen/Qwen3-8B", providers: [{ status: "live" }] },
    ]),
  );
  const poolUp = await spawnUpstream(
    modelsHandler([
      { id: "nitrogen-auto", owned_by: "nitrogen" },
      { id: "Qwen/Qwen3-8B", owned_by: "nitrogen-cloud" },
      { id: "local", owned_by: "nitrogen" },
      { id: "local:builtin", owned_by: "nitrogen" },
      { id: "local:my-finetune", owned_by: "nitrogen", description: "My model" },
    ]),
  );
  const cloud = await startCloud({
    env: {},
    backends: [
      backend("hf", hfUp.base, { acceptModel: isHfChatModel, defaultModel: "", catalogWithoutAuth: true }),
      backend("pool", poolUp.base, { defaultModel: "", acceptModel: isPoolChatModel, note: "Self-imported model." }),
    ],
  });
  try {
    const response = await fetch(`${cloud.base}/v1/models`);
    assert.equal(response.status, 200);
    const body = await response.json();
    const ids = body.data.map((m) => m.id);
    assert.deepEqual(ids, ["Qwen/Qwen3-8B", "meta-llama/Llama-3.2-3B-Instruct", "local:my-finetune"]);
    const qwen = body.data.find((m) => m.id === "Qwen/Qwen3-8B");
    assert.equal(qwen.provider, "hf");
    assert.equal(qwen.free, undefined);
    assert.equal(qwen.context_length, 65536);
    assert.equal(qwen.max_output_tokens, 8192);
    const local = body.data.find((m) => m.id === "local:my-finetune");
    assert.equal(local.provider, "pool");
    assert.equal(local.provider_name, "pool backend");
    assert.equal(local.free, undefined);
    assert.match(local.note, /Self-imported/);
  } finally {
    await cloud.close();
    await hfUp.close();
    await poolUp.close();
  }
});

test("named Hugging Face model streams SSE with the server token and strips unknown fields", async () => {
  const capture = [];
  const hfUp = await spawnUpstream((req, res, record) => {
    if (req.url.endsWith("/models")) {
      return modelsHandler([{ id: "Qwen/Qwen3-8B", providers: [{ status: "live" }] }])(req, res);
    }
    capture.push(record);
    res.writeHead(200, { "content-type": "text/event-stream; charset=utf-8" });
    res.write(`data: ${JSON.stringify({ model: "Qwen/Qwen3-8B", choices: [{ delta: { content: "Hello " } }] })}\n\n`);
    res.write(`data: ${JSON.stringify({ model: "Qwen/Qwen3-8B", choices: [{ delta: { content: "world" } }] })}\n\n`);
    res.end("data: [DONE]\n\n");
  });
  const cloud = await startCloud({
    env: { HF_TOKEN: "hf_server_token_123456" },
    backends: [backend("hf", hfUp.base, { defaultModel: "", acceptModel: isHfChatModel, auth: (ctx) => (ctx.env.HF_TOKEN || "").trim() || null })],
  });
  try {
    const response = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        model: "Qwen/Qwen3-8B",
        messages: userMessage,
        stream: true,
        max_tokens: 0,
        unknown_field: "ignored-field",
      }),
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("x-nitrogen-backend"), "hf");
    assert.equal(response.headers.get("x-nitrogen-model"), "Qwen/Qwen3-8B");
    assert.match(await response.text(), /Hello /);
    assert.equal(capture.length, 1);
    assert.equal(capture[0].headers.authorization, "Bearer hf_server_token_123456");
    assert.equal(capture[0].body.model, "Qwen/Qwen3-8B");
    assert.equal(capture[0].body.stream, true);
    assert.equal(capture[0].body.unknown_field, undefined);
    assert.equal(capture[0].body.max_tokens, undefined);
    assert.equal(capture[0].body.user, undefined);
    assert.equal(capture[0].headers["x-hf-token"], undefined);
  } finally {
    await cloud.close();
    await hfUp.close();
  }
});

test("a repo id is sent straight to the Hugging Face router even without a catalog entry", async () => {
  let sent = null;
  const hfUp = await spawnUpstream((req, res, record) => {
    if (req.url.endsWith("/models")) return json(res, 200, { object: "list", data: [] });
    sent = record;
    sse(res, "direct repo");
  });
  const cloud = await startCloud({
    env: { HF_TOKEN: "hf_server_token_123456" },
    backends: [backend("hf", hfUp.base, { defaultModel: "", acceptModel: isHfChatModel })],
  });
  try {
    const response = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ model: "someorg/Some-FineTune-GGUF", messages: userMessage, stream: true }),
    });
    assert.equal(response.status, 200);
    assert.match(await response.text(), /direct repo/);
    assert.equal(sent.body.model, "someorg/Some-FineTune-GGUF");
  } finally {
    await cloud.close();
    await hfUp.close();
  }
});

test("a client Hugging Face token works without a server token and never leaks or forwards raw", async () => {
  const seen = [];
  const hfUp = await spawnUpstream((req, res, record) => {
    if (req.url.endsWith("/models")) return modelsHandler([{ id: "Qwen/Qwen3-8B", providers: [{ status: "live" }] }])(req, res);
    seen.push(record);
    if (record.body.model === "org/rejected") {
      return json(res, 401, { error: { message: "Invalid credentials: hf_client_secret_value_123456" } });
    }
    sse(res, "with my token");
  });
  const cloud = await startCloud({ env: { NITROGEN_CLOUD_HF_URL: hfUp.base } });
  try {
    const health = await (await fetch(`${cloud.base}/health`)).json();
    assert.equal(health.backends[0].id, "hf");
    assert.equal(health.backends[0].configured, false);
    // The public catalog is still listed without any token.
    const models = await (await fetch(`${cloud.base}/v1/models`)).json();
    assert.deepEqual(models.data.map((m) => m.id), ["Qwen/Qwen3-8B", "hfspace:gpt-oss-20b"]);
    const free = models.data.find((m) => m.id === "hfspace:gpt-oss-20b");
    assert.equal(free.provider, "hfspace");
    assert.match(free.note, /free|quota/i);

    const noToken = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ model: "Qwen/Qwen3-8B", messages: userMessage }),
    });
    assert.equal(noToken.status, 503);
    const noTokenBody = await noToken.json();
    assert.equal(noTokenBody.error.code, "backend_not_configured");
    assert.match(noTokenBody.error.message, /HF_TOKEN/);
    const badSpace = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ model: "hfspace:anything", messages: userMessage }),
    });
    assert.equal(badSpace.status, 400);
    assert.equal((await badSpace.json()).error.code, "model_not_found");
    assert.equal(seen.length, 0);

    const bad = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json", "x-hf-token": "short bad" },
      body: JSON.stringify({ model: "Qwen/Qwen3-8B", messages: userMessage }),
    });
    assert.equal(bad.status, 400);
    const badBody = await bad.text();
    assert.match(badBody, /x-hf-token/);
    assert.ok(!badBody.includes("short bad"));

    const token = "hf_client_token_1234567890";
    const ok = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json", "x-hf-token": token },
      body: JSON.stringify({ model: "Qwen/Qwen3-8B", messages: userMessage, stream: true }),
    });
    assert.equal(ok.status, 200);
    assert.match(await ok.text(), /with my token/);
    assert.equal(seen.at(-1).headers.authorization, `Bearer ${token}`);
    assert.equal(seen.at(-1).headers["x-hf-token"], undefined);
    assert.ok(!JSON.stringify(seen.at(-1).body).includes(token));

    const rejected = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json", "x-hf-token": token },
      body: JSON.stringify({ model: "org/rejected", messages: userMessage }),
    });
    assert.equal(rejected.status, 401);
    const rejectedBody = await rejected.text();
    assert.match(rejectedBody, /Hugging Face rejected the token/);
    assert.ok(!rejectedBody.includes(token), "client token must not be echoed in errors");
    assert.equal(validHfToken(token), token);
    assert.equal(validHfToken("bad token"), null);
    assert.equal(validHfToken(""), null);
    assert.equal(validHfToken("x".repeat(300)), null);
  } finally {
    await cloud.close();
    await hfUp.close();
  }
});

test("a Hugging Face repo without any token explains how to connect Hugging Face", async () => {
  const hfUp = await spawnUpstream(modelsHandler([{ id: "Qwen/Qwen3-8B", providers: [{ status: "live" }] }]));
  const cloud = await startCloud({ env: { NITROGEN_CLOUD_HF_URL: hfUp.base } });
  try {
    const response = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ model: "AtomicChat/Qwen3-8B-Uncensored-GGUF", messages: userMessage }),
    });
    assert.equal(response.status, 503);
    const body = await response.json();
    assert.equal(body.error.code, "backend_not_configured");
    assert.match(body.error.message, /HF_TOKEN/);
    assert.match(body.error.message, /Closest models in the catalog: Qwen\/Qwen3-8B/);
    assert.ok(!/kilo|ovh|horde|pollinations|blockrun|grex/i.test(body.error.message));
  } finally {
    await cloud.close();
    await hfUp.close();
  }
});

test("pool models route by local: id and pool copies race with the fastest winning", async () => {
  const slow = await spawnUpstream((req, res) => {
    if (req.url.endsWith("/models")) return modelsHandler([{ id: "local:shared-model" }])(req, res);
    setTimeout(() => sse(res, "slow copy"), 400);
  });
  const fast = await spawnUpstream((req, res) => {
    if (req.url.endsWith("/models")) return modelsHandler([{ id: "local:shared-model" }])(req, res);
    setTimeout(() => sse(res, "fast copy"), 30);
  });
  const cloud = await startCloud({
    env: {},
    backends: [
      backend("pool", slow.base, { defaultModel: "", acceptModel: isPoolChatModel }),
      backend("pool-2", fast.base, { defaultModel: "", acceptModel: isPoolChatModel }),
    ],
    hedgeDelayMs: 40,
  });
  try {
    const started = Date.now();
    const response = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ model: "local:shared-model", messages: userMessage, stream: true }),
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("x-nitrogen-backend"), "pool-2");
    assert.match(await response.text(), /fast copy/);
    assert.ok(Date.now() - started < 350, "answered before the slow copy");

    // A pool-2: prefix pins that pool member.
    const pinned = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ model: "pool-2:local:shared-model", messages: userMessage, stream: true }),
    });
    assert.equal(pinned.status, 200);
    assert.equal(pinned.headers.get("x-nitrogen-backend"), "pool-2");
    await pinned.text();
  } finally {
    await cloud.close();
    await slow.close();
    await fast.close();
  }
});

test("pool models appear in a key-protected default cloud catalog and route to the pool host", async () => {
  const auth = { authorization: "Bearer gateway-secret-123456" };
  const poolCalls = [];
  const poolUp = await spawnUpstream((req, res, record) => {
    const pathname = new URL(req.url, "http://x").pathname;
    if (pathname.endsWith("/models")) {
      poolCalls.push(record.url);
      return modelsHandler([
        { id: "nitrogen-auto", owned_by: "nitrogen" },
        { id: "local", owned_by: "nitrogen" },
        { id: "local:builtin", owned_by: "nitrogen" },
        { id: "local:my-finetune", owned_by: "nitrogen", description: "My finetune" },
        { id: "local:My Fine-Tune", owned_by: "nitrogen", description: "My Fine-Tune" },
      ])(req, res);
    }
    sse(res, "from the pool");
  });
  const hfUp = await spawnUpstream(modelsHandler([{ id: "Qwen/Qwen3-8B", providers: [{ status: "live" }] }]));
  const cloud = await startCloud({
    env: {
      NITROGEN_CLOUD_KEY: "gateway-secret-123456",
      NITROGEN_CLOUD_HF_URL: hfUp.base,
      NITROGEN_CLOUD_POOL_URLS: poolUp.base,
      NITROGEN_CLOUD_POOL_KEY: "pool-secret",
    },
  });
  try {
    const health = await (await fetch(`${cloud.base}/health`)).json();
    assert.deepEqual(health.backends.map((b) => b.id), ["hf", "pool", "hfspace"]);
    assert.equal(health.backends.find((b) => b.id === "pool").configured, true);
    // Without the gateway key every API route is refused before any pool call.
    assert.equal((await fetch(`${cloud.base}/v1/models`)).status, 401);
    const models = await (await fetch(`${cloud.base}/v1/models`, { headers: auth })).json();
    assert.deepEqual(models.data.map((m) => m.id), [
      "Qwen/Qwen3-8B",
      "local:my-finetune",
      "local:My Fine-Tune",
      "hfspace:gpt-oss-20b",
    ]);
    // The pool catalog is read with ?local=1, never at the plain /models path.
    assert.deepEqual(poolCalls, ["/v1/models?local=1"]);
    const response = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json", ...auth },
      body: JSON.stringify({ model: "local:my-finetune", messages: userMessage, stream: true }),
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("x-nitrogen-backend"), "pool");
    assert.match(await response.text(), /from the pool/);
    // A readable model name with spaces and capitals routes unchanged to the pool host.
    const named = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json", ...auth },
      body: JSON.stringify({ model: "local:My Fine-Tune", messages: userMessage, stream: true }),
    });
    assert.equal(named.status, 200);
    assert.equal(named.headers.get("x-nitrogen-backend"), "pool");
    assert.equal(named.headers.get("x-nitrogen-model"), "local:My Fine-Tune");
    assert.match(await named.text(), /from the pool/);
    const chatPosts = poolUp.requests.filter((r) => r.method === "POST");
    assert.deepEqual(
      chatPosts.map((r) => r.body.model),
      ["local:my-finetune", "local:My Fine-Tune"],
    );
    assert.equal(chatPosts.at(-1).headers.authorization, "Bearer pool-secret");
  } finally {
    await cloud.close();
    await hfUp.close();
    await poolUp.close();
  }
});

test("health shows why a pool catalog fetch failed", async () => {
  const auth = { authorization: "Bearer gateway-secret-123456" };
  // A pool base URL without /v1 makes the gateway ask for /models?local=1, which 404s here.
  const poolUp = await spawnUpstream((req, res) => {
    res.writeHead(404, { "content-type": "application/json" });
    res.end(JSON.stringify({ error: "not found" }));
  });
  const hfUp = await spawnUpstream(modelsHandler([{ id: "Qwen/Qwen3-8B", providers: [{ status: "live" }] }]));
  const cloud = await startCloud({
    env: {
      NITROGEN_CLOUD_KEY: "gateway-secret-123456",
      NITROGEN_CLOUD_HF_URL: hfUp.base,
      NITROGEN_CLOUD_POOL_URLS: poolUp.base,
      NITROGEN_CLOUD_POOL_KEY: "pool-secret",
    },
  });
  try {
    const before = (await (await fetch(`${cloud.base}/health`)).json()).backends.find((b) => b.id === "pool");
    assert.equal(before.catalog_ok, null);
    assert.equal(before.catalog_error, null);
    const models = await (await fetch(`${cloud.base}/v1/models`, { headers: auth })).json();
    assert.deepEqual(models.data.map((m) => m.id), ["Qwen/Qwen3-8B", "hfspace:gpt-oss-20b"]);
    const after = (await (await fetch(`${cloud.base}/health`)).json()).backends.find((b) => b.id === "pool");
    assert.equal(after.catalog_ok, false);
    assert.equal(after.catalog_error, "HTTP 404");
    assert.equal(after.models_cached, 0);
  } finally {
    await cloud.close();
    await hfUp.close();
    await poolUp.close();
  }
});

test("a keyless gateway ignores configured pool hosts so strangers cannot use them", async () => {
  let poolRequests = 0;
  const poolUp = await spawnUpstream((req, res) => {
    poolRequests += 1;
    if (new URL(req.url, "http://x").pathname.endsWith("/models")) {
      return modelsHandler([{ id: "local:my-model" }])(req, res);
    }
    sse(res, "pool answer");
  });
  const hfUp = await spawnUpstream(modelsHandler([{ id: "Qwen/Qwen3-8B", providers: [{ status: "live" }] }]));
  const cloud = await startCloud({
    env: {
      NITROGEN_CLOUD_HF_URL: hfUp.base,
      NITROGEN_CLOUD_POOL_URLS: poolUp.base,
      NITROGEN_CLOUD_POOL_KEY: "pool-secret-123456",
    },
  });
  try {
    const health = await (await fetch(`${cloud.base}/health`)).json();
    assert.equal(health.backends.find((b) => b.id === "pool").configured, false);
    const models = await (await fetch(`${cloud.base}/v1/models`)).json();
    assert.deepEqual(models.data.map((m) => m.id), ["Qwen/Qwen3-8B", "hfspace:gpt-oss-20b"]);
    const response = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ model: "local:my-model", messages: userMessage, stream: true }),
    });
    assert.equal(response.status, 404);
    const body = await response.json();
    assert.equal(body.error.code, "model_not_found");
    assert.equal(poolRequests, 0, "a keyless gateway must not call a pool host");
  } finally {
    await cloud.close();
    await hfUp.close();
    await poolUp.close();
  }
});

test("a local: model request uses only pool hosts, never a same-name hosted copy", async () => {
  let hfChats = 0;
  const hfUp = await spawnUpstream((req, res) => {
    if (req.url.endsWith("/models")) {
      return modelsHandler([{ id: "Qwen/Qwen3-8B", providers: [{ status: "live" }] }])(req, res);
    }
    hfChats += 1;
    sse(res, "hosted answer");
  });
  const poolChats = [];
  const poolUp = await spawnUpstream((req, res, record) => {
    if (new URL(req.url, "http://x").pathname.endsWith("/models")) {
      return modelsHandler([{ id: "local:Qwen3-8B" }])(req, res);
    }
    poolChats.push(record.body);
    sse(res, "pool answer");
  });
  const cloud = await startCloud({
    env: {
      NITROGEN_CLOUD_KEY: "gateway-secret-123456",
      NITROGEN_CLOUD_HF_URL: hfUp.base,
      HF_TOKEN: "hf_server_token_123456",
      NITROGEN_CLOUD_POOL_URLS: poolUp.base,
      NITROGEN_CLOUD_POOL_KEY: "pool-secret-123456",
    },
  });
  try {
    const response = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: "Bearer gateway-secret-123456" },
      body: JSON.stringify({ model: "local:Qwen3-8B", messages: userMessage, stream: true }),
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("x-nitrogen-backend"), "pool");
    assert.equal(response.headers.get("x-nitrogen-model"), "local:Qwen3-8B");
    assert.match(await response.text(), /pool answer/);
    assert.equal(hfChats, 0, "a local: request must not race the hosted copy");
    assert.deepEqual(poolChats.map((body) => body.model), ["local:Qwen3-8B"]);
  } finally {
    await cloud.close();
    await hfUp.close();
    await poolUp.close();
  }
});

test("pool and gateway keys are redacted from upstream errors", async () => {
  const poolKey = "pool-secret-abcdef";
  const gatewayKey = "gateway-secret-123456";
  const poolUp = await spawnUpstream((req, res) => {
    if (new URL(req.url, "http://x").pathname.endsWith("/models")) {
      return modelsHandler([{ id: "local:leaky-model" }])(req, res);
    }
    json(res, 500, { error: { message: `failed with ${poolKey} and ${gatewayKey}` } });
  });
  const cloud = await startCloud({
    env: { NITROGEN_CLOUD_KEY: gatewayKey, NITROGEN_CLOUD_POOL_KEY: poolKey },
    backends: [backend("pool", poolUp.base, { defaultModel: "", acceptModel: isPoolChatModel })],
  });
  try {
    const response = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${gatewayKey}` },
      body: JSON.stringify({ model: "local:leaky-model", messages: userMessage, stream: true }),
    });
    assert.equal(response.status, 500);
    const text = await response.text();
    assert.ok(!text.includes(poolKey), "the pool key must not be echoed");
    assert.ok(!text.includes(gatewayKey), "the gateway key must not be echoed");
    assert.match(text, /\[redacted\]/);
  } finally {
    await cloud.close();
    await poolUp.close();
  }
});

test("auto route uses the Hugging Face catalog when a token is present and a key-protected pool otherwise", async () => {
  let hfBody = null;
  const hfUp = await spawnUpstream((req, res, record) => {
    if (req.url.endsWith("/models")) {
      return modelsHandler([
        { id: "org/reasoning-first", providers: [{ status: "live" }], reasoning: { mandatory: true } },
        { id: "Qwen/Qwen3-8B", providers: [{ status: "live" }] },
      ])(req, res);
    }
    hfBody = record.body;
    sse(res, "hf auto");
  });
  const cloud = await startCloud({
    env: { NITROGEN_CLOUD_HF_URL: hfUp.base, HF_TOKEN: "hf_server_token_123456" },
  });
  try {
    const response = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ model: "nitrogen-auto", messages: userMessage, stream: true }),
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("x-nitrogen-backend"), "hf");
    assert.equal(response.headers.get("x-nitrogen-model"), "Qwen/Qwen3-8B");
    assert.match(await response.text(), /hf auto/);
    assert.equal(hfBody.model, "Qwen/Qwen3-8B");

    const envOverride = await startCloud({
      env: { NITROGEN_CLOUD_HF_URL: hfUp.base, HF_TOKEN: "hf_server_token_123456", NITROGEN_CLOUD_HF_MODEL: "org/pinned-chat" },
    });
    try {
      const pinned = await fetch(`${envOverride.base}/v1/chat/completions`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ model: "nitrogen-auto", messages: userMessage, stream: true }),
      });
      assert.equal(pinned.status, 200);
      assert.equal(pinned.headers.get("x-nitrogen-model"), "org/pinned-chat");
      await pinned.text();
    } finally {
      await envOverride.close();
    }
  } finally {
    await cloud.close();
    await hfUp.close();
  }

  const poolUp = await spawnUpstream((req, res) => {
    if (new URL(req.url, "http://x").pathname.endsWith("/models")) return modelsHandler([{ id: "local:pool-default" }])(req, res);
    sse(res, "pool auto");
  });
  const poolOnly = await startCloud({
    env: { NITROGEN_CLOUD_POOL_URLS: poolUp.base, NITROGEN_CLOUD_KEY: "gateway-secret-123456" },
  });
  try {
    const response = await fetch(`${poolOnly.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: "Bearer gateway-secret-123456" },
      body: JSON.stringify({ model: "nitrogen-auto", messages: userMessage, stream: true }),
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("x-nitrogen-backend"), "pool");
    assert.equal(response.headers.get("x-nitrogen-model"), "local:pool-default");
    assert.match(await response.text(), /pool auto/);
  } finally {
    await poolOnly.close();
    await poolUp.close();
  }
});

test("auto route with no connected host explains what the operator must configure", async () => {
  const hfUp = await spawnUpstream(modelsHandler([]));
  const cloud = await startCloud({
    env: { NITROGEN_CLOUD_HF_URL: hfUp.base },
    backends: [
      backend("hf", hfUp.base, {
        defaultModel: "",
        acceptModel: isHfChatModel,
        catalogWithoutAuth: true,
        configured: (ctx) => Boolean(ctx.hfToken),
        auth: (ctx) => ctx.hfToken,
      }),
    ],
  });
  try {
    const response = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ model: "nitrogen-auto", messages: userMessage }),
    });
    assert.equal(response.status, 503);
    const body = await response.json();
    assert.equal(body.error.code, "no_backend");
    assert.match(body.error.message, /HF_TOKEN/);
    assert.match(body.error.message, /NITROGEN_CLOUD_POOL_URLS/);
  } finally {
    await cloud.close();
    await hfUp.close();
  }
});

test("embedded model requests are rejected before any backend is called", async () => {
  let calls = 0;
  const up = await spawnUpstream((req, res) => {
    calls += 1;
    if (req.url.endsWith("/models")) return modelsHandler([])(req, res);
    sse(res, "no");
  });
  const cloud = await startCloud({ env: {}, backends: [backend("hf", up.base, { defaultModel: "", acceptModel: isHfChatModel })] });
  try {
    for (const [model, reason] of [
      ["BAAI/bge-large-en-v1.5", "embedding"],
      ["openai/whisper-large-v3", "non-chat"],
    ]) {
      const response = await fetch(`${cloud.base}/v1/chat/completions`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ model, messages: userMessage }),
      });
      assert.equal(response.status, 400);
      const body = await response.json();
      assert.equal(body.error.code, "model_not_chat");
      assert.ok(body.error.message.includes(reason === "embedding" ? "embedding model" : "not a chat model"));
    }
    assert.equal(calls, 0, "no chat or catalog request should reach the backend");
  } finally {
    await cloud.close();
    await up.close();
  }
});

test("unknown repo ids are classified from Hugging Face metadata before routing", async () => {
  let calls = 0;
  const up = await spawnUpstream((req, res) => {
    calls += 1;
    if (req.url.endsWith("/models")) return modelsHandler([])(req, res);
    sse(res, "no");
  });
  const fetchImpl = async (url, init) => {
    if (String(url) === "https://huggingface.co/api/models/org/embed-only") {
      return new Response(JSON.stringify({ pipeline_tag: "sentence-similarity" }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }
    return noHfMetadata(url, init);
  };
  const cloud = await startCloud({ env: {}, backends: [backend("hf", up.base, { defaultModel: "", acceptModel: isHfChatModel, configured: (ctx) => Boolean(ctx.hfToken), auth: (ctx) => ctx.hfToken })], fetchImpl });
  try {
    const response = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ model: "org/embed-only", messages: userMessage }),
    });
    assert.equal(response.status, 400);
    const body = await response.json();
    assert.equal(body.error.code, "model_not_chat");
    assert.match(body.error.message, /embedding model/);
    assert.equal(calls, 0);

    // Unknown chat-like repo with no token explains the token need instead of a dead end.
    const plain = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ model: "org/some-gguf", messages: userMessage }),
    });
    assert.equal(plain.status, 503);
    assert.equal((await plain.json()).error.code, "backend_not_configured");
  } finally {
    await cloud.close();
    await up.close();
  }
});

test("unlisted non-repo models get a clear 404 that names only the two supported sources", async () => {
  const hfUp = await spawnUpstream(
    modelsHandler([{ id: "Qwen/Qwen3-32B", providers: [{ status: "live" }] }, { id: "Qwen/Qwen3-8B", providers: [{ status: "live" }] }]),
  );
  const cloud = await startCloud({
    env: { HF_TOKEN: "hf_server_token_123456" },
    backends: [backend("hf", hfUp.base, { defaultModel: "", acceptModel: isHfChatModel })],
  });
  try {
    const response = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ model: "Qwen3-8B-unknown", messages: userMessage }),
    });
    assert.equal(response.status, 404);
    const body = await response.json();
    assert.equal(body.error.code, "model_not_found");
    assert.match(body.error.message, /Hugging Face/);
    assert.match(body.error.message, /self-imported models/);
    assert.match(body.error.message, /Closest models in the catalog: Qwen\/Qwen3-8B/);
    assert.ok(!/token or payment|keyless|kilo|ovh|horde|pollinations|blockrun|grex/i.test(body.error.message));
  } finally {
    await cloud.close();
    await hfUp.close();
  }
});

test("named copies that all fail return every failure", async () => {
  const alpha = await spawnUpstream((req, res) => {
    if (req.url.endsWith("/models")) return modelsHandler([{ id: "local:failing-model" }])(req, res);
    json(res, 500, { error: { message: "upstream alpha exploded" } });
  });
  const beta = await spawnUpstream((req, res) => {
    if (req.url.endsWith("/models")) return modelsHandler([{ id: "local:failing-model" }])(req, res);
    json(res, 502, { error: { message: "upstream beta exploded" } });
  });
  const cloud = await startCloud({
    env: {},
    backends: [
      backend("alpha", alpha.base, { defaultModel: "", acceptModel: isPoolChatModel }),
      backend("beta", beta.base, { defaultModel: "", acceptModel: isPoolChatModel }),
    ],
    hedgeDelayMs: 30,
  });
  try {
    const response = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ model: "local:failing-model", messages: userMessage }),
    });
    assert.ok(response.status === 500 || response.status === 502, `unexpected status ${response.status}`);
    const body = await response.json();
    assert.match(body.error.message, /upstream alpha exploded/);
    assert.match(body.error.message, /upstream beta exploded/);
  } finally {
    await cloud.close();
    await alpha.close();
    await beta.close();
  }
});

test("a single named copy keeps retry-after on rate limits", async () => {
  const limited = await spawnUpstream((req, res) => {
    if (req.url.endsWith("/models")) return modelsHandler([{ id: "local:limited-model" }])(req, res);
    json(res, 429, { error: { message: "slow down" } }, { "retry-after": "7" });
  });
  const cloud = await startCloud({
    env: {},
    backends: [backend("pool", limited.base, { defaultModel: "", acceptModel: isPoolChatModel })],
  });
  try {
    const response = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ model: "local:limited-model", messages: userMessage }),
    });
    assert.equal(response.status, 429);
    assert.equal(response.headers.get("retry-after"), "7");
    assert.equal((await response.json()).error.type, "rate_limit_error");
  } finally {
    await cloud.close();
    await limited.close();
  }
});

test("a failed catalog refresh keeps stale models and waits before retrying", async () => {
  let fail = false;
  let calls = 0;
  const up = await spawnUpstream((req, res) => {
    calls += 1;
    if (fail) return json(res, 503, { error: { message: "down" } });
    return modelsHandler([{ id: "Qwen/Qwen3-8B", providers: [{ status: "live" }] }])(req, res);
  });
  let now = 1000;
  const cloud = await startCloud({
    env: {},
    backends: [backend("hf", up.base, { defaultModel: "", catalogWithoutAuth: true })],
    now: () => now,
    catalogTtlMs: 1000,
  });
  try {
    const first = await (await fetch(`${cloud.base}/v1/models`)).json();
    assert.deepEqual(first.data.map((m) => m.id), ["Qwen/Qwen3-8B"]);
    const hitsAfterFirst = calls;
    fail = true;
    now += 2000;
    const second = await (await fetch(`${cloud.base}/v1/models`)).json();
    assert.deepEqual(second.data.map((m) => m.id), ["Qwen/Qwen3-8B"]);
    assert.equal(calls, hitsAfterFirst + 1);
    fail = false;
    now += 100;
    await (await fetch(`${cloud.base}/v1/models`)).json();
    assert.equal(calls, hitsAfterFirst + 1, "failed catalog is cached before retrying");
    now += 50_000;
    const third = await (await fetch(`${cloud.base}/v1/models`)).json();
    assert.deepEqual(third.data.map((m) => m.id), ["Qwen/Qwen3-8B"]);
    assert.equal(calls, hitsAfterFirst + 2);
  } finally {
    await cloud.close();
    await up.close();
  }
});

test("auto route hedges a slow host and commits to the first fast host", async () => {
  const slow = await spawnUpstream((req, res) => {
    if (req.url.endsWith("/models")) return modelsHandler([{ id: "slow-model" }])(req, res);
    setTimeout(() => sse(res, "slow answer"), 3000);
  });
  const fast = await spawnUpstream((req, res) => {
    if (req.url.endsWith("/models")) return modelsHandler([{ id: "fast-model" }])(req, res);
    setTimeout(() => sse(res, "fast answer"), 30);
  });
  const cloud = await startCloud({
    env: {},
    backends: [
      backend("slow", slow.base, { defaultModel: "slow-model" }),
      backend("fast", fast.base, { defaultModel: "fast-model" }),
    ],
    hedgeDelayMs: 40,
  });
  try {
    const started = Date.now();
    const response = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ model: "nitrogen-auto", messages: userMessage, stream: true }),
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("x-nitrogen-backend"), "fast");
    assert.match(await response.text(), /fast answer/);
    assert.ok(Date.now() - started < 1500, "did not wait for the slow host");
  } finally {
    await cloud.close();
    await slow.close();
    await fast.close();
  }
});

test("auto route does not start a backup when the primary answers quickly", async () => {
  let backupCalls = 0;
  const primary = await spawnUpstream((req, res) => {
    if (req.url.endsWith("/models")) return modelsHandler([{ id: "primary-model" }])(req, res);
    sse(res, "primary answer");
  });
  const backup = await spawnUpstream((req, res) => {
    backupCalls += 1;
    if (req.url.endsWith("/models")) return modelsHandler([{ id: "backup-model" }])(req, res);
    sse(res, "backup answer");
  });
  const cloud = await startCloud({
    env: {},
    backends: [
      backend("primary", primary.base, { defaultModel: "primary-model" }),
      backend("backup", backup.base, { defaultModel: "backup-model" }),
    ],
    hedgeDelayMs: 200,
  });
  try {
    const response = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ model: "nitrogen-auto", messages: userMessage, stream: true }),
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("x-nitrogen-backend"), "primary");
    await response.text();
    await new Promise((resolve) => setTimeout(resolve, 250));
    assert.equal(backupCalls, 0);
  } finally {
    await cloud.close();
    await primary.close();
    await backup.close();
  }
});

test("a backend that does not answer headers is skipped by failover", async () => {
  const hanging = await spawnUpstream((req, res) => {
    if (req.url.endsWith("/models")) return modelsHandler([{ id: "local:m" }])(req, res);
    // Never answers headers.
  });
  const good = await spawnUpstream((req, res) => {
    if (req.url.endsWith("/models")) return modelsHandler([{ id: "local:m" }])(req, res);
    sse(res, "good answer");
  });
  const cloud = await startCloud({
    env: {},
    backends: [
      backend("hanging", hanging.base, { defaultModel: "", acceptModel: isPoolChatModel }),
      backend("good", good.base, { defaultModel: "", acceptModel: isPoolChatModel }),
    ],
    headerTimeoutMs: 150,
    hedgeDelayMs: 40,
  });
  try {
    const started = Date.now();
    const response = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ model: "local:m", messages: userMessage, stream: true }),
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("x-nitrogen-backend"), "good");
    assert.match(await response.text(), /good answer/);
    assert.ok(Date.now() - started < 1500);
  } finally {
    await cloud.close();
    await hanging.close();
    await good.close();
  }
});

test("exact matches still fail over to normalized copies on other backends", async () => {
  const first = await spawnUpstream((req, res) => {
    if (req.url.endsWith("/models")) return modelsHandler([{ id: "org/Some-Model" }])(req, res);
    json(res, 405, { error: { message: "method not allowed" } });
  });
  const second = await spawnUpstream((req, res) => {
    if (req.url.endsWith("/models")) return modelsHandler([{ id: "other/Some-Model" }])(req, res);
    sse(res, "backup model");
  });
  const cloud = await startCloud({
    env: {},
    backends: [
      backend("first", first.base, { defaultModel: "" }),
      backend("second", second.base, { defaultModel: "" }),
    ],
    hedgeDelayMs: 30,
  });
  try {
    const response = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ model: "org/Some-Model", messages: userMessage, stream: true }),
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("x-nitrogen-backend"), "second");
    assert.match(await response.text(), /backup model/);
    assert.equal(second.requests.at(-1).body.model, "other/Some-Model");
  } finally {
    await cloud.close();
    await first.close();
    await second.close();
  }
});

test("a queued copy with only SSE keep-alives cannot beat a copy that writes real content", async () => {
  const queued = await spawnUpstream((req, res) => {
    if (req.url.endsWith("/models")) return modelsHandler([{ id: "local:queued-copy" }])(req, res);
    res.writeHead(200, { "content-type": "text/event-stream; charset=utf-8" });
    res.write(": keep-alive\r\n\r\n");
    setTimeout(() => {
      try {
        res.write(`data: ${JSON.stringify({ choices: [{ delta: { content: "queued copy" } }] })}\n\n`);
        res.end("data: [DONE]\n\n");
      } catch {
        // The gateway already aborted this attempt.
      }
    }, 900);
  });
  const writer = await spawnUpstream((req, res) => {
    if (req.url.endsWith("/models")) return modelsHandler([{ id: "local:queued-copy" }])(req, res);
    setTimeout(() => {
      try {
        sse(res, "writer copy");
      } catch {
        // The gateway already aborted this attempt.
      }
    }, 120);
  });
  const cloud = await startCloud({
    env: {},
    backends: [
      backend("queued", queued.base, { defaultModel: "", acceptModel: isPoolChatModel }),
      backend("writer", writer.base, { defaultModel: "", acceptModel: isPoolChatModel }),
    ],
    hedgeDelayMs: 40,
  });
  try {
    const started = Date.now();
    const response = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ model: "local:queued-copy", messages: userMessage, stream: true }),
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("x-nitrogen-backend"), "writer");
    assert.match(await response.text(), /writer copy/);
    assert.ok(Date.now() - started < 800, "answered before the queued copy wrote content");
  } finally {
    await cloud.close();
    await queued.close();
    await writer.close();
  }
});

test("non-401 Hugging Face errors redact the caller token", async () => {
  const token = "hf_client_secret_1234567890";
  const hfUp = await spawnUpstream((req, res) => {
    if (req.url.endsWith("/models")) return modelsHandler([{ id: "Qwen/Qwen3-8B", providers: [{ status: "live" }] }])(req, res);
    json(res, 500, { error: { message: `upstream failed for ${token}` } });
  });
  const cloud = await startCloud({ env: { NITROGEN_CLOUD_HF_URL: hfUp.base } });
  try {
    const response = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json", "x-hf-token": token },
      body: JSON.stringify({ model: "Qwen/Qwen3-8B", messages: userMessage }),
    });
    assert.equal(response.status, 500);
    const text = await response.text();
    assert.ok(!text.includes(token), "Hugging Face token must not be echoed in non-401 errors");
    assert.match(text, /\[redacted\]/);
  } finally {
    await cloud.close();
    await hfUp.close();
  }
});

test("optional shared key gates the API but not health, and request validation is strict", async () => {
  const up = await spawnUpstream((req, res) => {
    if (req.url.endsWith("/models")) return modelsHandler([{ id: "local:ok-model" }])(req, res);
    sse(res, "ok");
  });
  const cloud = await startCloud({
    env: { NITROGEN_CLOUD_KEY: "gate-secret" },
    backends: [backend("pool", up.base, { defaultModel: "", acceptModel: isPoolChatModel })],
  });
  try {
    assert.equal((await fetch(`${cloud.base}/health`)).status, 200);
    assert.equal((await fetch(`${cloud.base}/v1/models`)).status, 401);
    const listed = await fetch(`${cloud.base}/v1/models`, { headers: { authorization: "Bearer gate-secret" } });
    assert.equal(listed.status, 200);
    const wrong = await fetch(`${cloud.base}/v1/models`, { headers: { authorization: "Bearer wrong" } });
    assert.equal(wrong.status, 401);
    const post = (body, headers = {}) =>
      fetch(`${cloud.base}/v1/chat/completions`, {
        method: "POST",
        headers: { "content-type": "application/json", authorization: "Bearer gate-secret", ...headers },
        body: typeof body === "string" ? body : JSON.stringify(body),
      });
    assert.equal((await post("{")).status, 400);
    assert.equal((await post({ model: "local:ok-model", messages: [] })).status, 400);
    assert.equal((await post({ model: "local:ok-model", messages: userMessage, stream: "yes" })).status, 400);
    assert.equal((await post({ model: "local:ok-model", messages: [{ role: "", content: "hi" }] })).status, 400);
    assert.equal((await post({ model: "x".repeat(257), messages: userMessage })).status, 400);
    assert.equal((await post({ model: "local:ok-model", messages: userMessage, tools: "no" })).status, 400);
    assert.equal((await post({ model: "imported:pollinations:openai-fast", messages: userMessage })).status, 400);
    assert.equal((await post({ model: "local:ok-model", messages: userMessage }, { "x-nitrogen-provider": "{bad" })).status, 400);
    assert.equal((await post({ model: "local:ok-model", messages: userMessage }, { "x-nitrogen-provider": JSON.stringify({ preset: "nope" }) })).status, 400);
    const good = await post({ model: "local:ok-model", messages: userMessage });
    assert.equal(good.status, 200);
    assert.match(await good.text(), /ok/);
    assert.equal((await fetch(`${cloud.base}/nope`)).status, 404);
    const options = await fetch(`${cloud.base}/v1/models`, { method: "OPTIONS" });
    assert.equal(options.status, 204);
    assert.match(options.headers.get("access-control-allow-headers"), /x-hf-token/);
    assert.match(options.headers.get("access-control-allow-headers"), /x-nitrogen-provider/);
    assert.equal(options.headers.get("access-control-allow-origin"), null);
    const evilOptions = await fetch(`${cloud.base}/v1/models`, { method: "OPTIONS", headers: { origin: "https://evil.example" } });
    assert.equal(evilOptions.headers.get("access-control-allow-origin"), null);
    const appOptions = await fetch(`${cloud.base}/v1/models`, {
      method: "OPTIONS",
      headers: { origin: "https://nitrogen-llm.vercel.app" },
    });
    assert.equal(appOptions.headers.get("access-control-allow-origin"), "https://nitrogen-llm.vercel.app");
    assert.equal(appOptions.headers.get("vary"), "Origin");
    const root = await (await fetch(`${cloud.base}/`)).json();
    assert.equal(root.name, "Nitrogen Cloud");
    assert.equal(root.version, "2.2.0");
  } finally {
    await cloud.close();
    await up.close();
  }
});
