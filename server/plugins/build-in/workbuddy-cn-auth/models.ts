//! WorkBuddy CN 模型同步：以本机客户端的完整模型表为骨架，
//! 从模型网关 GET /v2/enterprises/personal/models 拉取到的模型覆盖/追加，保证始终展示完整列表。
import type { JsonValue, PluginContext } from "cursor-byok:plugin";
import type { ModelDefinition, ModelSupport } from "cursor-byok:model";
import { authorizedGatewayHeaders } from "./headers.ts";
import { accountData, isTokenExpired, refreshAccessToken } from "./resources.ts";

const DEFAULT_MAX_OUTPUT_TOKENS = 131_072;
const NON_CHAT_MODEL_TAGS = new Set([
  "text-to-image",
  "image-to-image",
  "text-to-video",
  "image-to-video",
]);

type RawModel = {
  id: string;
  displayName: string;
  images: boolean;
  maxOutputTokens?: number;
  description?: string;
};

/**
 * WorkBuddy CN 5.8.x 桌面客户端的完整对话模型目录。
 * id 为 /v2/chat/completions 接受的值，取自本机 WorkBuddy 客户端实际配置。
 */
const FALLBACK_MODELS: RawModel[] = [
  {
    id: "hy4std",
    displayName: "Hy4",
    images: true,
    maxOutputTokens: 64_000,
    description: "最新旗舰模型，Agent与多模专长",
  },
  {
    id: "hy4flash-free",
    displayName: "Hy4 Flash (Free)",
    images: true,
    maxOutputTokens: 64_000,
    description: "更轻量、更高效的日常主力模型",
  },
  {
    id: "hy4flash",
    displayName: "Hy4 Flash",
    images: true,
    maxOutputTokens: 64_000,
    description: "更轻量、更高效的日常主力模型",
  },
  {
    id: "minimax-m4",
    displayName: "MiniMax-M4",
    images: true,
    maxOutputTokens: 128_000,
    description: "MiniMax 全新旗舰模型，支持长程编码",
  },
  {
    id: "deepseek-v4.1-flash",
    displayName: "DeepSeek-V4.1-Flash",
    images: true,
    maxOutputTokens: 128_000,
    description: "支持 1M 上下文窗口，原生多模态",
  },
  {
    id: "deepseek-v4-pro",
    displayName: "DeepSeek-V4-Pro",
    images: true,
    maxOutputTokens: 128_000,
    description: "DeepSeek 旗舰模型，支持 1M 上下文窗口",
  },
  {
    id: "glm-5.4",
    displayName: "GLM-5.4",
    images: true,
    maxOutputTokens: 32_768,
    description: "原生多模态模型，擅长视觉理解与专业任务",
  },
  {
    id: "glm-5.3",
    displayName: "GLM-5.3",
    images: true,
    maxOutputTokens: 64_000,
    description: "旗舰模型，擅长复杂软件工程与长程 Agent 任务",
  },
  {
    id: "glm-5.3-flash",
    displayName: "GLM-5.3-Flash",
    images: true,
    maxOutputTokens: 131_072,
    description: "原生多模态模型，擅长视觉理解与专业任务",
  },
  {
    id: "glm-5.2",
    displayName: "GLM-5.2",
    images: true,
    maxOutputTokens: 64_000,
    description: "1M 上下文，擅长长程任务",
  },
  {
    id: "space-bunny",
    displayName: "Space-Bunny",
    images: true,
    maxOutputTokens: 128_000,
    description: "推理速度极快，编码能力强劲，支持原生多模态输入",
  },
  {
    id: "minimax-m3.1-flash",
    displayName: "MiniMax-M3.1-Flash",
    images: true,
    maxOutputTokens: 128_000,
    description: "原生多模态，擅长 agentic 与编程任务",
  },
  {
    id: "kimi-k3.1-pro",
    displayName: "Kimi-K3.1-Pro",
    images: true,
    maxOutputTokens: 32_000,
    description: "Kimi 旗舰模型，代码与长程 Agent 能力全面升级",
  },
  {
    id: "kimi-k3-1",
    displayName: "Kimi-K3",
    images: true,
    maxOutputTokens: 32_000,
    description: "擅长复杂长程自主任务与前端开发",
  },
  {
    id: "kimi-k2.8-preview",
    displayName: "Kimi-K2.8-Preview",
    images: true,
    maxOutputTokens: 64_000,
    description: "擅长长程自主任务与推理",
  },
  {
    id: "step-5",
    displayName: "Step-5",
    images: true,
    maxOutputTokens: 64_000,
    description: "阶跃星辰新一代旗舰模型，擅长软件工程与创意设计",
  },
  {
    id: "mimo-v2.6-pro",
    displayName: "Xiaomi MiMo-V2.6-Pro",
    images: true,
    maxOutputTokens: 128_000,
    description: "旗舰推理模型，面向复杂工作流",
  },
  {
    id: "hy4-preview",
    displayName: "Hy4 Preview",
    images: true,
    maxOutputTokens: 64_000,
    description: "腾讯混元 Hy4 预览通道",
  },
];

function toDefinition(model: RawModel): ModelDefinition {
  return {
    id: model.id,
    displayName: model.displayName,
    ...(model.description ? { description: model.description } : {}),
    maxOutputTokens: model.maxOutputTokens ?? DEFAULT_MAX_OUTPUT_TOKENS,
    capabilities: { images: model.images },
  };
}

function record(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown>
    : null;
}

function text(value: unknown): string | null {
  return typeof value === "string" && value.trim() ? value.trim() : null;
}

function positiveInteger(value: unknown): number | null {
  const parsed = typeof value === "number"
    ? value
    : typeof value === "string"
    ? Number(value)
    : NaN;
  return Number.isFinite(parsed) && parsed > 0 ? Math.floor(parsed) : null;
}

export function modelsUrl(gatewayBase: string): string {
  return `${gatewayBase.replace(/\/+$/, "")}/v2/enterprises/personal/models`;
}

function fallbackModelsUrl(gatewayBase: string): string {
  return `${gatewayBase.replace(/\/+$/, "")}/console/enterprises/personal/models`;
}

export function chatUrl(gatewayBase: string): string {
  return `${gatewayBase.replace(/\/+$/, "")}/v2/chat/completions`;
}

function isNonChatModel(raw: Record<string, unknown>): boolean {
  if (raw.disabled === true) return true;
  if (!Array.isArray(raw.tags)) return false;
  return raw.tags.some((tag) => typeof tag === "string" && NON_CHAT_MODEL_TAGS.has(tag));
}

/** 把网关响应解析为 ModelDefinition 列表。 */
export function parseModelsResponse(body: unknown): ModelDefinition[] {
  const root = record(body);
  const nestedData = record(root?.data);
  const source = Array.isArray(body)
    ? body
    : Array.isArray(root?.models)
    ? root.models
    : Array.isArray(root?.data)
    ? root.data
    : Array.isArray(nestedData?.models)
    ? nestedData.models
    : null;
  if (!source) throw new Error("WorkBuddy 模型发现响应不包含模型列表");
  const seen = new Set<string>();
  const models: ModelDefinition[] = [];
  for (const item of source) {
    const raw = typeof item === "string" ? { id: item } : record(item);
    if (!raw || isNonChatModel(raw)) continue;
    const id = text(raw.id ?? raw.model ?? raw.slug ?? raw.name);
    if (!id || seen.has(id)) continue;
    seen.add(id);
    const capabilities = record(raw.capabilities);
    const images = raw.supportsImages === true || raw.supports_images === true ||
      raw.supports_vision === true || raw.supportsVision === true ||
      capabilities?.images === true;
    const description = text(raw.descriptionZh ?? raw.description);
    models.push({
      id,
      displayName: text(raw.display_name ?? raw.displayName ?? raw.name ?? raw.title) ?? id,
      ...(description ? { description } : {}),
      maxOutputTokens: positiveInteger(
        raw.max_output_tokens ?? raw.maxOutputTokens ?? raw.max_completion_tokens,
      ) ?? DEFAULT_MAX_OUTPUT_TOKENS,
      capabilities: { images },
    });
  }
  return models;
}

/**
 * 合并策略：以完整静态表为骨架，API 返回的同 id 模型覆盖其展示字段，
 * API 独有的模型追加到列表。这样无论网关返回多少模型，用户都能看到完整目录。
 */
export function mergeModels(
  remote: ModelDefinition[],
  fallback: ModelDefinition[],
): ModelDefinition[] {
  const byId = new Map<string, ModelDefinition>();
  for (const model of fallback) byId.set(model.id, { ...model });
  for (const model of remote) {
    const base = byId.get(model.id);
    byId.set(model.id, {
      id: model.id,
      displayName: base?.displayName ?? model.displayName,
      ...(model.description ?? base?.description
        ? { description: model.description ?? base!.description }
        : {}),
      maxOutputTokens: model.maxOutputTokens ?? base?.maxOutputTokens ??
        DEFAULT_MAX_OUTPUT_TOKENS,
      capabilities: {
        images: model.capabilities?.images ?? base?.capabilities?.images ?? false,
      },
    });
  }
  return [...byId.values()];
}

export function fallbackModels(): ModelDefinition[] {
  return FALLBACK_MODELS.map(toDefinition);
}

async function fetchRemoteModels(
  accessToken: string,
  gatewayBase: string,
  openId: string | null,
  context: PluginContext,
): Promise<{ status: number; models: ModelDefinition[] | null }> {
  for (const url of [modelsUrl(gatewayBase), fallbackModelsUrl(gatewayBase)]) {
    const response = await context.network.fetch(url, {
      method: "GET",
      headers: authorizedGatewayHeaders(accessToken, gatewayBase, "application/json", openId),
    });
    if (response.status === 401 || response.status === 403) {
      return { status: response.status, models: null };
    }
    if (response.status < 200 || response.status >= 300) continue;
    try {
      const body = JSON.parse(response.body) as JsonValue;
      const remote = parseModelsResponse(body);
      if (remote.length > 0) return { status: response.status, models: remote };
    } catch {
      continue;
    }
  }
  return { status: 0, models: null };
}

export const workbuddyModels: ModelSupport = {
  list: async ({ resource }, context: PluginContext): Promise<ModelDefinition[]> => {
    if (!resource) throw new Error("请先添加 WorkBuddy CN 凭证后再同步模型");
    const data = accountData(resource);
    const baseline = fallbackModels();
    let accessToken = data.accessToken;
    try {
      if (data.refreshToken && isTokenExpired(data)) {
        const refreshed = await refreshAccessToken(data, context.network);
        if (refreshed) accessToken = refreshed.accessToken;
      }
      let result = await fetchRemoteModels(accessToken, data.gatewayBase, data.openId, context);
      if ((result.status === 401 || result.status === 403) && data.refreshToken) {
        const refreshed = await refreshAccessToken(data, context.network);
        if (refreshed) {
          result = await fetchRemoteModels(
            refreshed.accessToken,
            data.gatewayBase,
            data.openId,
            context,
          );
        }
      }
      return result.models && result.models.length > 0
        ? mergeModels(result.models, baseline)
        : baseline;
    } catch {
      // 网络异常同样回落完整静态表。
      return baseline;
    }
  },
};
