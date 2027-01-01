import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import http from "node:http";
import { test } from "node:test";

import { PROVIDER_PRESETS, createCloudHandler, parseProviderHeader, validProviderKey } from "../src/cloud.mjs";

const defaultFetch = globalThis.fetch.bind(globalThis);
const pollinationsHeader = JSON.stringify({ preset: "pollinations", apiKey: "" });
const openRouterHeader = (apiKey) => JSON.stringify({ preset: "openrouter", apiKey });
const userMessage = [{ role: "user", content: "Hello" }];

async function startCloud(options = {}) {
  const handler = createCloudHandler(options);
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

function json(res, status, payload, headers = {}) {
  res.writeHead(status, { "content-type": "application/json", ...headers });
  res.end(JSON.stringify(payload));
}

test("provider presets and header parsing are strict and match the Rust list", () => {
  assert.deepEqual(Object.keys(PROVIDER_PRESETS), [
    "openrouter",
    "groq",
    "gemini",
    "together",
    "deepseek",
    "mistral",
    "xai",
    "openai",
    "fireworks",
    "pollinations",
  ]);
  assert.equal(PROVIDER_PRESETS.pollinations.requiresKey, false);
  for (const preset of Object.values(PROVIDER_PRESETS)) {
    const header = parseProviderHeader(JSON.stringify({ preset: preset.id, apiKey: preset.requiresKey ? "sk-test-123456" : "" }));
    assert.equal(header.ok, true, `${preset.id} should parse`);
    assert.equal(header.provider.preset, preset.id);
  }
  assert.equal(parseProviderHeader("").provider, null);
  assert.equal(parseProviderHeader("{bad").code, "invalid_provider");
  assert.equal(parseProviderHeader("[]").code, "invalid_provider");
  assert.equal(parseProviderHeader(JSON.stringify({ preset: "openrouter" })).code, "provider_key_required");
  assert.equal(parseProviderHeader(JSON.stringify({ preset: "openrouter", apiKey: "bad key" })).code, "invalid_provider_key");
  assert.equal(parseProviderHeader(JSON.stringify({ preset: "constructor" })).code, "unknown_provider");
  assert.equal(parseProviderHeader(JSON.stringify({ preset: "__proto__" })).code, "invalid_provider");
  assert.equal(parseProviderHeader(JSON.stringify({ preset: "pollinations", apiKey: "k".repeat(513) })).ok, false);
  assert.equal(parseProviderHeader("x".repeat(4097)).ok, false);
  assert.equal(parseProviderHeader(JSON.stringify({ preset: "pollinations", apiKey: "bad\nkey" })).ok, false);
  assert.equal(validProviderKey("sk-abc_123"), "sk-abc_123");
  assert.equal(validProviderKey("has space"), null);

  const rust = readFileSync(new URL("../../crates/types/src/lib.rs", import.meta.url), "utf8");
  const block = rust.match(/pub const PROVIDER_PRESETS: &\[ProviderPreset\] = &\[([\s\S]*?)\];/);
  assert.ok(block, "PROVIDER_PRESETS block not found");
  const ids = [...block[1].matchAll(/id:\s*"([a-z0-9-]+)"/g)].map((m) => m[1]);
  assert.deepEqual(Object.keys(PROVIDER_PRESETS), ids);
});

test("imported providers list and chat through fixed preset URLs, keep keys local, and never cache across keys", async () => {
  const calls = [];
  const fetchImpl = async (url, init = {}) => {
    const target = String(url);
    const headers = new Headers(init.headers || {});
    const body = typeof init.body === "string" ? JSON.parse(init.body) : null;
    calls.push({ url: target, headers, body });
    if (target === "https://text.pollinations.ai/openai/models") {
      return new Response(
        JSON.stringify({
          object: "list",
          data: [
            { id: "openai-fast", description: "Free chat model" },
            { id: "text-embedding-3-small", description: "Embedding model" },
            { id: "openai-audio", description: "Audio model" },
          ],
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    if (target === "https://text.pollinations.ai/openai/chat/completions") {
      return new Response(
        `data: ${JSON.stringify({ model: "openai-fast", choices: [{ delta: { content: "free reply" } }] })}\n\ndata: [DONE]\n\n`,
        { status: 200, headers: { "content-type": "text/event-stream; charset=utf-8" } },
      );
    }
    if (target === "https://openrouter.ai/api/v1/models") {
      const auth = headers.get("authorization") || "";
      const id = auth === "Bearer key-a-123456" ? "model-a" : "model-b";
      return new Response(JSON.stringify({ data: [{ id, name: "chat model" }] }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }
    if (target === "https://openrouter.ai/api/v1/chat/completions") {
      const auth = headers.get("authorization") || "";
      if (auth === "Bearer key-a-123456") {
        return new Response(JSON.stringify({ error: { message: "bad credentials for key-a-123456" } }), {
          status: 401,
          headers: { "content-type": "application/json" },
        });
      }
      return new Response(
        `data: ${JSON.stringify({ choices: [{ delta: { content: "openrouter reply" } }] })}\n\ndata: [DONE]\n\n`,
        { status: 200, headers: { "content-type": "text/event-stream" } },
      );
    }
    return new Response("unexpected URL", { status: 500 });
  };
  const cloud = await startCloud({ env: {}, backends: [], fetchImpl });
  try {
    // Free preset: no key, namespaced catalog, embedding and audio models filtered out.
    const freeModels = await fetch(`${cloud.base}/v1/models`, { headers: { "x-nitrogen-provider": pollinationsHeader } });
    assert.equal(freeModels.status, 200);
    const freeBody = await freeModels.json();
    assert.deepEqual(freeBody.data.map((m) => m.id), ["imported:pollinations:openai-fast"]);
    assert.equal(freeBody.data[0].provider, "imported:pollinations");
    assert.equal(freeBody.data[0].provider_name, "Pollinations (free)");
    assert.match(freeBody.data[0].note, /Free anonymous tier/);
    assert.equal(calls[0].url, "https://text.pollinations.ai/openai/models");
    assert.equal(calls[0].headers.get("authorization"), null);

    // A malicious baseUrl in the header is ignored; only the allowlisted preset URL is used.
    const openModelsA = await (await fetch(`${cloud.base}/v1/models`, {
      headers: { "x-nitrogen-provider": JSON.stringify({ preset: "openrouter", apiKey: "key-a-123456", baseUrl: "https://evil.example" }) },
    })).json();
    assert.deepEqual(openModelsA.data.map((m) => m.id), ["imported:openrouter:model-a"]);
    assert.equal(calls.at(-1).url, "https://openrouter.ai/api/v1/models");
    // A second key for the same preset gets its own catalog, never the first key's cache.
    const openModelsB = await (await fetch(`${cloud.base}/v1/models`, {
      headers: { "x-nitrogen-provider": openRouterHeader("key-b-123456") },
    })).json();
    assert.deepEqual(openModelsB.data.map((m) => m.id), ["imported:openrouter:model-b"]);
    assert.equal(calls.at(-1).url, "https://openrouter.ai/api/v1/models");

    // Free chat routes through the gateway to Pollinations and strips the namespace.
    const freeChat = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json", "x-nitrogen-provider": pollinationsHeader, "x-hf-token": "hf_client_token_1234567890" },
      body: JSON.stringify({ model: "imported:pollinations:openai-fast", messages: userMessage, stream: true }),
    });
    assert.equal(freeChat.status, 200);
    assert.equal(freeChat.headers.get("x-nitrogen-backend"), "imported:pollinations");
    assert.equal(freeChat.headers.get("x-nitrogen-model"), "openai-fast");
    assert.match(await freeChat.text(), /free reply/);
    const sentFree = calls.at(-1);
    assert.equal(sentFree.url, "https://text.pollinations.ai/openai/chat/completions");
    assert.equal(sentFree.body.model, "openai-fast");
    assert.equal(sentFree.headers.get("authorization"), null);
    assert.equal(sentFree.headers.get("x-hf-token"), null);

    // Authenticated chat forwards the key only as a Bearer token to the allowlisted provider.
    const paidChat = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json", "x-nitrogen-provider": openRouterHeader("key-b-123456"), "x-hf-token": "hf_client_token_1234567890" },
      body: JSON.stringify({ model: "imported:openrouter:model-b", messages: userMessage, stream: true }),
    });
    assert.equal(paidChat.status, 200);
    assert.match(await paidChat.text(), /openrouter reply/);
    const sentPaid = calls.at(-1);
    assert.equal(sentPaid.url, "https://openrouter.ai/api/v1/chat/completions");
    assert.equal(sentPaid.headers.get("authorization"), "Bearer key-b-123456");
    assert.equal(sentPaid.headers.get("x-hf-token"), null);

    // Upstream errors cannot echo the API key back to the caller.
    const rejected = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json", "x-nitrogen-provider": openRouterHeader("key-a-123456") },
      body: JSON.stringify({ model: "imported:openrouter:model-a", messages: userMessage }),
    });
    assert.equal(rejected.status, 401);
    const rejectedText = await rejected.text();
    assert.ok(!rejectedText.includes("key-a-123456"));
    assert.match(rejectedText, /\[redacted\]/);

    // Missing, mismatched, unknown, or non-chat imported requests fail before any upstream call.
    const before = calls.length;
    const missing = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ model: "imported:pollinations:openai-fast", messages: userMessage }),
    });
    assert.equal(missing.status, 400);
    assert.equal((await missing.json()).error.code, "provider_not_configured");
    const mismatch = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json", "x-nitrogen-provider": openRouterHeader("key-b-123456") },
      body: JSON.stringify({ model: "imported:pollinations:openai-fast", messages: userMessage }),
    });
    assert.equal(mismatch.status, 400);
    assert.equal((await mismatch.json()).error.code, "provider_not_configured");
    const unknown = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json", "x-nitrogen-provider": pollinationsHeader },
      body: JSON.stringify({ model: "imported:nope:some-model", messages: userMessage }),
    });
    assert.equal(unknown.status, 400);
    assert.equal((await unknown.json()).error.code, "unknown_provider");
    const nonChat = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json", "x-nitrogen-provider": pollinationsHeader },
      body: JSON.stringify({ model: "imported:pollinations:text-embedding-3-small", messages: userMessage }),
    });
    assert.equal(nonChat.status, 400);
    assert.equal((await nonChat.json()).error.code, "model_not_chat");
    assert.equal(calls.length, before, "rejected imported requests must not reach a provider");
  } finally {
    await cloud.close();
  }
});

test("auto route fails over from Hugging Face billing errors to the free Space and returns the final answer", async () => {
  const hfUp = await spawnUpstream((req, res) => {
    if (req.url.endsWith("/models")) return json(res, 200, { object: "list", data: [{ id: "Qwen/Qwen3-8B", providers: [{ status: "live" }] }] });
    json(res, 402, { error: { message: "Add a card to get Inference Providers credits." } });
  });
  const spaceCalls = [];
  let mode = "ok";
  const token = "hf_client_token_1234567890";
  const fetchImpl = async (url, init = {}) => {
    const target = String(url);
    if (!target.startsWith("https://space.example/")) return defaultFetch(url, init);
    const headers = new Headers(init.headers || {});
    const body = typeof init.body === "string" ? JSON.parse(init.body) : null;
    spaceCalls.push({ target, headers, body });
    if (target === "https://space.example/gradio_api/call/chat") {
      if (mode === "quota") {
        return new Response(JSON.stringify({ error: { message: `ZeroGPU quota exceeded for ${token}` } }), {
          status: 429,
          headers: { "content-type": "application/json" },
        });
      }
      return new Response(JSON.stringify({ event_id: "evt-123" }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }
    if (target === "https://space.example/gradio_api/call/chat/evt-123") {
      const sseText = [
        "event: generating",
        `data: ${JSON.stringify(["<details open><summary>Thinking</summary>\n\nprivate reasoning\n\n</details>\n\n"])}`,
        "",
        "event: generating",
        `data: ${JSON.stringify(["<details open><summary>Thinking</summary>\n\nlonger reasoning\n\n</details>\n\npo"])}`,
        "",
        "event: complete",
        `data: ${JSON.stringify(["<details open><summary>Thinking</summary>\n\nlonger reasoning\n\n</details>\n\npong"])}`,
        "",
        "",
      ].join("\n");
      return new Response(sseText, { status: 200, headers: { "content-type": "text/event-stream" } });
    }
    return new Response("not found", { status: 404 });
  };
  const cloud = await startCloud({
    env: { NITROGEN_CLOUD_HF_URL: hfUp.base, NITROGEN_CLOUD_HFSPACE_URL: "https://space.example" },
    fetchImpl,
    hedgeDelayMs: 30,
  });
  try {
    const response = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json", "x-hf-token": token },
      body: JSON.stringify({
        model: "nitrogen-auto",
        messages: [
          { role: "system", content: "Be brief." },
          { role: "user", content: "Hello" },
        ],
        stream: true,
        max_tokens: 96,
        temperature: 0.2,
        top_p: 0.9,
      }),
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("x-nitrogen-backend"), "hfspace");
    assert.equal(response.headers.get("x-nitrogen-model"), "hfspace:gpt-oss-20b");
    assert.match(response.headers.get("content-type"), /text\/event-stream/);
    const body = await response.text();
    assert.match(body, /pong/);
    assert.ok(!body.includes("private reasoning"));
    assert.ok(!body.includes("longer reasoning"));
    assert.match(body, /data: \[DONE\]/);
    assert.equal(hfUp.requests.filter((r) => r.url.endsWith("/chat/completions")).length, 1);
    assert.equal(hfUp.requests.find((r) => r.url.endsWith("/chat/completions")).headers.authorization, `Bearer ${token}`);

    const submit = spaceCalls.find((c) => c.target === "https://space.example/gradio_api/call/chat");
    assert.ok(submit);
    assert.equal(submit.headers.get("x-hf-authorization"), `Bearer ${token}`);
    assert.equal(submit.headers.get("authorization"), null);
    assert.ok(!JSON.stringify(submit.body).includes(token));
    assert.deepEqual(submit.body.data.slice(0, 6), ["Hello", [], 96, "Be brief.", 0.2, 0.9]);
    assert.equal(submit.body.data[6], 50);
    assert.equal(submit.body.data[7], 1.0);
    const poll = spaceCalls.find((c) => c.target.endsWith("/evt-123"));
    assert.equal(poll.headers.get("x-hf-authorization"), `Bearer ${token}`);
    assert.ok(!poll.target.includes(token));

    // Quota failures are explained plainly and never echo the caller's Hugging Face token.
    mode = "quota";
    const limited = await fetch(`${cloud.base}/v1/chat/completions`, {
      method: "POST",
      headers: { "content-type": "application/json", "x-hf-token": token },
      body: JSON.stringify({ model: "nitrogen-auto", messages: userMessage, stream: true }),
    });
    assert.equal(limited.status, 429);
    const limitedText = await limited.text();
    assert.match(limitedText, /free quota/i);
    assert.ok(!limitedText.includes(token), "Hugging Face token must not be echoed in errors");
  } finally {
    await cloud.close();
    await hfUp.close();
  }
});
