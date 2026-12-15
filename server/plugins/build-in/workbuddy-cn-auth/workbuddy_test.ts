import type { PluginContext } from "cursor-byok:plugin";
import type { ProviderOutput } from "cursor-byok:provider";
import type { ResourceSnapshot } from "cursor-byok:resource";
import { CLIENT_HEADERS, WORKBUDDY_VERSION } from "./config.ts";
import { authorizedGatewayHeaders, workbuddyGatewayHeaders } from "./headers.ts";
import { chatUrl, fallbackModels, mergeModels, modelsUrl, parseModelsResponse } from "./models.ts";
import { workbuddyProvider } from "./provider.ts";
import {
  type AccountData,
  accountData,
  credentialDraft,
  isJwtExpired,
  parseCredentialFiles,
  refreshAccessToken,
  refreshAccount,
  RESOURCE_TYPE,
} from "./resources.ts";

function assert(condition: unknown, message = "assertion failed"): asserts condition {
  if (!condition) throw new Error(message);
}

function assertEquals(actual: unknown, expected: unknown, message?: string): void {
  const left = JSON.stringify(actual);
  const right = JSON.stringify(expected);
  if (left !== right) {
    throw new Error(`${message ? message + ": " : ""}expected ${right}, received ${left}`);
  }
}

function mockContext(
  fetchHandler: PluginContext["network"]["fetch"],
  streamHandler?: PluginContext["network"]["stream"],
): PluginContext {
  return {
    signal: new AbortController().signal,
    network: {
      fetch: fetchHandler,
      stream: streamHandler ?? (() => Promise.reject(new Error("stream not mocked"))),
    },
  };
}

Deno.test("models discovery parses enterprise model envelopes and filters non-chat or disabled entries", () => {
  const models = parseModelsResponse({
    code: 0,
    data: {
      models: [
        {
          id: "hy4std",
          name: "Hy4",
          supportsImages: true,
          maxOutputTokens: 64000,
          descriptionZh: "旗舰模型",
        },
        { id: "hy4std", name: "duplicate" },
        { id: "wb-lite", name: "Disabled", disabled: true },
        { id: "hunyuan-image-alpha", name: "Image", tags: ["text-to-image"] },
        { id: "kling-video-v3", name: "Video", tags: ["text-to-video"] },
        { id: "glm-5.4", max_output_tokens: 32768, supports_vision: true },
      ],
    },
  });
  assertEquals(models.length, 2);
  assertEquals(models[0].id, "hy4std");
  assertEquals(models[0].displayName, "Hy4");
  assertEquals(models[0].description, "旗舰模型");
  assertEquals(models[0].maxOutputTokens, 64000);
  assertEquals(models[0].capabilities?.images, true);
  assertEquals(models[1].id, "glm-5.4");
  assertEquals(models[1].maxOutputTokens, 32768);
  assertEquals(models[1].capabilities?.images, true);
});

Deno.test("model endpoints use WorkBuddy personal models path without double slashes", () => {
  assertEquals(
    modelsUrl("https://copilot.tencent.com/"),
    "https://copilot.tencent.com/v2/enterprises/personal/models",
  );
  assertEquals(
    chatUrl("https://copilot.tencent.com"),
    "https://copilot.tencent.com/v2/chat/completions",
  );
});

Deno.test("gateway headers carry WorkBuddy 5.8.3 identity, domain, user id, and fresh conversation ids", () => {
  const first = workbuddyGatewayHeaders("https://copilot.tencent.com", "user-42");
  const second = workbuddyGatewayHeaders("https://copilot.tencent.com");
  assert(first["x-conversation-id"] !== second["x-conversation-id"], "conversation id must rotate");
  assert(first["x-request-id"] !== second["x-request-id"], "request id must rotate");
  assertEquals(first["x-ide-type"], "WorkBuddy");
  assertEquals(first["x-ide-version"], WORKBUDDY_VERSION);
  assertEquals(first["x-domain"], "copilot.tencent.com");
  assertEquals(first["x-private-data"], "true");
  assertEquals(first["x-agent-intent"], "craft");
  assertEquals(first["x-agent-purpose"], "conversation");
  assertEquals(first["x-codebuddy-request"], "1");
  assertEquals(first["x-user-id"], "user-42");
  assertEquals(first["x-no-user-id"], undefined);
  assertEquals(second["x-no-user-id"], "1");
  assertEquals(first.referer, "https://copilot.tencent.com/");
});

Deno.test("authorized headers include Bearer token", () => {
  const headers = authorizedGatewayHeaders(
    "tok-123",
    "https://copilot.tencent.com",
    "application/json",
    "u-1",
  );
  assertEquals(headers.authorization, "Bearer tok-123");
  assertEquals(headers.accept, "application/json");
  assertEquals(headers["x-user-id"], "u-1");
});

Deno.test("JWT expiry uses exp claim with buffer", () => {
  const expired = btoa(JSON.stringify({ exp: Math.floor(Date.now() / 1000) - 10 }));
  const future = btoa(JSON.stringify({ exp: Math.floor(Date.now() / 1000) + 3600 }));
  assert(isJwtExpired(`h.${expired}.s`), "past exp must be expired");
  assert(!isJwtExpired(`h.${future}.s`), "future exp must be valid");
  assert(!isJwtExpired("opaque-token"), "opaque token cannot be judged expired");
});

Deno.test("refreshAccessToken posts to /v2/plugin/auth/token/refresh with refresh header", async () => {
  const calls: Array<
    { url: string; method?: string; headers?: Record<string, string>; body?: string }
  > = [];
  const ctx = mockContext((url, init) => {
    calls.push({ url, method: init?.method, headers: init?.headers, body: init?.body });
    return Promise.resolve({
      status: 200,
      headers: {},
      body: JSON.stringify({
        code: 0,
        data: { accessToken: "fresh-access", refreshToken: "fresh-refresh", expiresIn: 7200 },
      }),
    });
  });
  const data: AccountData = {
    accessToken: "stale-access",
    refreshToken: "rt-123",
    openId: "u-99",
    displayName: "Test",
    clientId: "",
    clientSecret: "",
    gatewayBase: "https://copilot.tencent.com/",
    expiresAtMs: Date.now() - 60_000,
    quota: null,
  };
  const refreshed = await refreshAccessToken(data, ctx.network);
  assert(refreshed !== null, "refreshAccessToken must succeed");
  assertEquals(refreshed.accessToken, "fresh-access");
  assertEquals(refreshed.refreshToken, "fresh-refresh");
  assertEquals(calls.length, 1);
  assertEquals(calls[0].url, "https://copilot.tencent.com/v2/plugin/auth/token/refresh");
  assertEquals(calls[0].method, "POST");
  assertEquals(calls[0].headers?.["x-refresh-token"], "rt-123");
  assertEquals(calls[0].headers?.["x-auth-refresh-source"], "plugin");
  assertEquals(calls[0].headers?.["x-domain"], "copilot.tencent.com");
  assertEquals(calls[0].headers?.["x-user-id"], "u-99");
  assertEquals(calls[0].body, "{}");
});

Deno.test("refreshAccount restores ready state after token refresh even when quota endpoint returns 404", async () => {
  const ctx = mockContext((url) => {
    if (url.endsWith("/v2/plugin/auth/token/refresh")) {
      return Promise.resolve({
        status: 200,
        headers: {},
        body: JSON.stringify({
          code: 0,
          data: { accessToken: "fresh-access", refreshToken: "fresh-rt", expiresIn: 7200 },
        }),
      });
    }
    return Promise.resolve({ status: 404, headers: {}, body: "Route Not Found" });
  });
  const resource: ResourceSnapshot = {
    id: "r-1",
    type: RESOURCE_TYPE,
    key: "workbuddy-cn:u-1",
    privateData: {
      accessToken: "expired-access",
      refreshToken: "valid-rt",
      openId: "u-1",
      displayName: "Test",
      clientId: "",
      clientSecret: "",
      gatewayBase: "https://copilot.tencent.com",
      expiresAtMs: Date.now() - 10_000,
      quota: null,
    },
    state: { status: "invalid", message: "expired" },
  };
  const patch = await refreshAccount(resource, ctx);
  assertEquals(patch.state?.status, "ready");
  const updated = patch.privateData as unknown as AccountData;
  assertEquals(updated.accessToken, "fresh-access");
  assertEquals(updated.refreshToken, "fresh-rt");
});

Deno.test("provider invoke proactively refreshes expired token and persists ready patch", async () => {
  const authHeadersSeen: string[] = [];
  const ctx = mockContext(
    (url) => {
      if (url.endsWith("/v2/plugin/auth/token/refresh")) {
        return Promise.resolve({
          status: 200,
          headers: {},
          body: JSON.stringify({
            code: 0,
            data: {
              accessToken: "proactive-access",
              refreshToken: "proactive-rt",
              expiresIn: 7200,
            },
          }),
        });
      }
      return Promise.resolve({ status: 404, headers: {}, body: "" });
    },
    (_url, init) => {
      authHeadersSeen.push(init?.headers?.authorization ?? "");
      return Promise.resolve({
        status: 200,
        headers: {},
        lines: (async function* () {
          yield 'data: {"choices":[{"delta":{"content":"ok"},"finish_reason":"stop"}]}';
          yield "data: [DONE]";
        })(),
      });
    },
  );
  const events: unknown[] = [];
  const output: ProviderOutput = { emit: (event) => events.push(event) };
  const result = await workbuddyProvider.invoke(
    {
      model: { id: "hy4std", displayName: "Hy4" },
      resource: {
        id: "r-1",
        type: RESOURCE_TYPE,
        key: "workbuddy-cn:u-1",
        privateData: {
          accessToken: "expired-access",
          refreshToken: "valid-rt",
          openId: "u-1",
          displayName: "Test",
          clientId: "",
          clientSecret: "",
          gatewayBase: "https://copilot.tencent.com",
          expiresAtMs: Date.now() - 60_000,
          quota: null,
        },
        state: { status: "invalid", message: "old error" },
      },
      request: {
        instructions: "",
        messages: [{ role: "user", content: [{ type: "text", text: "hi" }] }],
        tools: [],
        reasoning: { enabled: false, effort: null },
        latency: "standard",
        maxOutputTokens: null,
        cacheKey: null,
      },
    },
    output,
    ctx,
  );
  assertEquals(result.status, "completed");
  assertEquals(authHeadersSeen, ["Bearer proactive-access"]);
  assert(result.patch !== undefined, "completed result must persist refreshed credentials");
  assertEquals(result.patch.state?.status, "ready");
  assertEquals(
    (result.patch.privateData as unknown as AccountData).accessToken,
    "proactive-access",
  );
});

Deno.test("provider invoke refreshes token and retries once on HTTP 401", async () => {
  const authHeadersSeen: string[] = [];
  const ctx = mockContext(
    (url) => {
      if (url.endsWith("/v2/plugin/auth/token/refresh")) {
        return Promise.resolve({
          status: 200,
          headers: {},
          body: JSON.stringify({
            code: 0,
            data: { accessToken: "retried-access", refreshToken: "retried-rt", expiresIn: 7200 },
          }),
        });
      }
      return Promise.resolve({ status: 404, headers: {}, body: "" });
    },
    (_url, init) => {
      const auth = init?.headers?.authorization ?? "";
      authHeadersSeen.push(auth);
      if (auth === "Bearer revoked-access") {
        return Promise.resolve({
          status: 401,
          headers: {},
          lines: (async function* () {
            yield '{"error":"unauthorized"}';
          })(),
        });
      }
      return Promise.resolve({
        status: 200,
        headers: {},
        lines: (async function* () {
          yield 'data: {"choices":[{"delta":{"content":"recovered"},"finish_reason":"stop"}]}';
          yield "data: [DONE]";
        })(),
      });
    },
  );
  const output: ProviderOutput = { emit: () => {} };
  const result = await workbuddyProvider.invoke(
    {
      model: { id: "hy4std", displayName: "Hy4" },
      resource: {
        id: "r-1",
        type: RESOURCE_TYPE,
        key: "workbuddy-cn:u-1",
        privateData: {
          accessToken: "revoked-access",
          refreshToken: "valid-rt",
          openId: "u-1",
          displayName: "Test",
          clientId: "",
          clientSecret: "",
          gatewayBase: "https://copilot.tencent.com",
          expiresAtMs: Date.now() + 3_600_000,
          quota: null,
        },
        state: { status: "ready" },
      },
      request: {
        instructions: "",
        messages: [{ role: "user", content: [{ type: "text", text: "hi" }] }],
        tools: [],
        reasoning: { enabled: false, effort: null },
        latency: "standard",
        maxOutputTokens: null,
        cacheKey: null,
      },
    },
    output,
    ctx,
  );
  assertEquals(result.status, "completed");
  assertEquals(authHeadersSeen, ["Bearer revoked-access", "Bearer retried-access"]);
  assertEquals(result.patch?.state?.status, "ready");
  assertEquals((result.patch?.privateData as unknown as AccountData).accessToken, "retried-access");
});

Deno.test("credential import parses desktop info nested auth/account shape", async () => {
  const { credentials } = await parseCredentialFiles([{
    name: "workbuddy-desktop.info",
    content: JSON.stringify({
      auth: { accessToken: "eyJ.token.value", refreshToken: "rt-1" },
      account: { uid: "u-42" },
    }),
  }]);
  assertEquals(credentials.length, 1);
  assertEquals(credentials[0].accessToken, "eyJ.token.value");
  assertEquals(credentials[0].refreshToken, "rt-1");
  assertEquals(credentials[0].openId, "u-42");
});

Deno.test("credential import accepts raw bearer token", async () => {
  const { credentials } = await parseCredentialFiles([{
    name: "token.txt",
    content: "eyJhbGciOiJSUzI1NiJ9.payload.sig",
  }]);
  assertEquals(credentials.length, 1);
  assertEquals(credentials[0].accessToken, "eyJhbGciOiJSUzI1NiJ9.payload.sig");
});

Deno.test("credential draft produces stable key and round-trips through accountData", async () => {
  const draft = await credentialDraft({
    accessToken: "opaque-access-token",
    openId: "op-9f8e",
    displayName: "张三",
  });
  assert(draft.key.startsWith("workbuddy-cn:op-9f8e"), "key must use open id");
  const snapshot: ResourceSnapshot = {
    id: "r-1",
    type: RESOURCE_TYPE,
    key: draft.key,
    privateData: draft.privateData,
    state: { status: "ready" },
  };
  const data = accountData(snapshot);
  assertEquals(data.openId, "op-9f8e");
  assertEquals(data.displayName, "张三");
  assertEquals(data.gatewayBase, "https://copilot.tencent.com");
});

Deno.test("client headers identify official WorkBuddy client", () => {
  const headers = CLIENT_HEADERS;
  assert(headers["user-agent"].includes("WorkBuddy"), "user-agent must include WorkBuddy");
  assert(headers["user-agent"].includes("CodeBuddy"), "user-agent must include CodeBuddy");
  assertEquals(headers.origin, "https://www.codebuddy.cn");
});

Deno.test("fallback model catalog covers the current WorkBuddy 5.8.3 flagship model set", () => {
  const fallback = fallbackModels();
  const ids = fallback.map((m) => m.id);
  assert(ids.length >= 16, `expected >=16 models, got ${ids.length}`);
  for (
    const key of [
      "hy4std",
      "hy4flash-free",
      "minimax-m4",
      "deepseek-v4.1-flash",
      "glm-5.4",
      "glm-5.3-flash",
      "kimi-k3.1-pro",
      "kimi-k3-1",
      "step-5",
      "mimo-v2.6-pro",
    ]
  ) {
    assert(ids.includes(key), `missing model ${key}`);
  }
});

Deno.test("merge keeps remote override but fills from baseline", () => {
  const baseline = [
    {
      id: "glm-5.3",
      displayName: "GLM-5.3",
      description: "base desc",
      maxOutputTokens: 131072,
      capabilities: { images: false },
    },
    {
      id: "kimi-k3-1",
      displayName: "Kimi-K3",
      maxOutputTokens: 131072,
      capabilities: { images: false },
    },
  ];
  const remote = parseModelsResponse({
    data: [
      { id: "glm-5.3", name: "RemoteGLM", max_output_tokens: 4096, supports_vision: true },
      { id: "brand-new", name: "Brand New" },
    ],
  });
  const merged = mergeModels(remote, baseline);
  assertEquals(merged.length, 3);
  const glm = merged.find((m) => m.id === "glm-5.3")!;
  assertEquals(glm.displayName, "GLM-5.3", "baseline display name kept");
  assertEquals(glm.maxOutputTokens, 4096, "remote token limit wins");
  assertEquals(glm.capabilities?.images, true, "remote vision flag wins");
  const kimi = merged.find((m) => m.id === "kimi-k3-1")!;
  assertEquals(kimi.displayName, "Kimi-K3", "baseline-only model preserved");
  assert(merged.some((m) => m.id === "brand-new"), "remote-only model appended");
});
