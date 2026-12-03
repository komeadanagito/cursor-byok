//! Dedicated provider management page for Claude Code and Codex, using CC Switch schemas and editable live config editors.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  api,
  type AgentId,
  type AgentMode,
  type AgentProvider,
  type AgentToolSnapshot,
  type ClaudeFlags,
  type ClaudeModelSlot,
  type ClaudeSlots,
  type ProviderQuota,
  type QuotaWindow,
  type UpsertAgentProviderInput,
} from "../../shared/api";
import queryoneIconUrl from "../../shared/assets/icons/queryone.svg";
import deepseekIconUrl from "../../shared/assets/provider-icons/deepseek.svg";
import huoshanIconUrl from "../../shared/assets/provider-icons/huoshan.png";
import kimiIconUrl from "../../shared/assets/provider-icons/kimi.svg";
import minimaxIconUrl from "../../shared/assets/provider-icons/minimax.svg";
import zhipuIconUrl from "../../shared/assets/provider-icons/zhipu.svg";
import { useAppStore } from "../../shared/store/appStore";
import { cursorModelGroups, type CursorModelGroup } from "../models/CursorModelCards";
import presetStyles from "../models/CursorPresetChips.module.scss";
import cursorStyles from "../models/CursorSettings.module.scss";
import { PageActions } from "../../shell/PageActions";
import { PageContent } from "../../shell/layout/PageContent";
import { Button } from "../../shared/ui/Button";
import { Card } from "../../shared/ui/Card";
import { Checkbox } from "../../shared/ui/Checkbox";
import { ConfirmDialog } from "../../shared/ui/ConfirmDialog";
import controls from "../../shared/ui/Controls.module.scss";
import { FormField, SecretTextInput, TextInput } from "../../shared/ui/FormControls";
import { Icon } from "../../shared/ui/Icon";
import { JsonEditor } from "../../shared/ui/JsonEditor";
import { Modal } from "../../shared/ui/Modal";
import { Combobox, Select, type ComboboxHandle } from "../../shared/ui/Select";
import { TooltipTrigger } from "../../shared/ui/TooltipTrigger";
import { addIcon, claudeIcon, editIcon, openAiIcon, refreshIcon, trashIcon } from "../../shared/ui/icons";
import { useMessage } from "../../shared/ui/message";
import styles from "./AgentProviderPage.module.scss";

type SlotKey = keyof ClaudeSlots;

const CLAUDE_SLOT_ROWS: { key: SlotKey; label: string; hideDisplayName?: boolean; placeholder: string }[] = [
  { key: "sonnet", label: "Sonnet", placeholder: "claude-sonnet-4-6" },
  { key: "opus", label: "Opus", placeholder: "claude-opus-4-6" },
  { key: "fable", label: "Fable", placeholder: "claude-opus-4-6" },
  { key: "haiku", label: "Haiku", placeholder: "claude-haiku-4-5" },
  { key: "subagent", label: "Subagent", hideDisplayName: true, placeholder: "claude-sonnet-4-6" },
];

const CLAUDE_SLOT_ENV: [SlotKey, string, string | null][] = [
  ["sonnet", "ANTHROPIC_DEFAULT_SONNET_MODEL", "ANTHROPIC_DEFAULT_SONNET_MODEL_NAME"],
  ["opus", "ANTHROPIC_DEFAULT_OPUS_MODEL", "ANTHROPIC_DEFAULT_OPUS_MODEL_NAME"],
  ["fable", "ANTHROPIC_DEFAULT_FABLE_MODEL", "ANTHROPIC_DEFAULT_FABLE_MODEL_NAME"],
  ["haiku", "ANTHROPIC_DEFAULT_HAIKU_MODEL", "ANTHROPIC_DEFAULT_HAIKU_MODEL_NAME"],
  ["subagent", "CLAUDE_CODE_SUBAGENT_MODEL", null],
];

function emptySlot(): ClaudeModelSlot {
  return { display_name: "", model_id: "", support_1m: false };
}

function emptyClaudeSlots(): ClaudeSlots {
  return {
    sonnet: emptySlot(),
    opus: emptySlot(),
    fable: emptySlot(),
    haiku: emptySlot(),
    subagent: emptySlot(),
  };
}

function defaultClaudeFlags(isNew: boolean): ClaudeFlags {
  return {
    hide_attribution: false,
    enable_tool_search: false,
    disable_autoupdater: false,
    disable_artifact: false,
    disable_auto_mode_server: isNew,
  };
}

function stripOneM(model: string): string {
  const trimmed = model.trimEnd();
  return trimmed.toLowerCase().endsWith("[1m]") ? trimmed.slice(0, -4).trimEnd() : trimmed;
}

function hasOneM(model: string): boolean {
  return model.trimEnd().toLowerCase().endsWith("[1m]");
}

function setOneM(model: string, enabled: boolean): string {
  const base = stripOneM(model).trim();
  if (!base) return "";
  return enabled ? `${base}[1m]` : base;
}

function officialHintFor(agentId: AgentId): string {
  return agentId === "claude_code"
    ? t("账号随 Claude Code 当前登录变化")
    : t("账号随 Codex CLI 当前登录变化");
}

function mergeClaudeJson(draft: UpsertAgentProviderInput, existingKey: string): string {
  let root: Record<string, unknown> = {};
  if (draft.raw_config.trim()) {
    try {
      const parsed = JSON.parse(draft.raw_config);
      if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
        root = { ...(parsed as Record<string, unknown>) };
      }
    } catch {
      // Keep rebuilding from structured fields if current text is mid-edit.
    }
  }
  const env: Record<string, unknown> =
    root.env && typeof root.env === "object" && !Array.isArray(root.env)
      ? { ...(root.env as Record<string, unknown>) }
      : {};

  delete env.ANTHROPIC_AUTH_TOKEN;
  delete env.ANTHROPIC_API_KEY;
  const authKey = draft.auth_field === "ANTHROPIC_API_KEY" ? "ANTHROPIC_API_KEY" : "ANTHROPIC_AUTH_TOKEN";
  const key = draft.api_key.trim() || (existingKey ? "sk-***" : "");
  if (key) env[authKey] = key;

  if (draft.base_url.trim()) env.ANTHROPIC_BASE_URL = draft.base_url.trim();
  else delete env.ANTHROPIC_BASE_URL;

  if (draft.model_id.trim()) env.ANTHROPIC_MODEL = draft.model_id.trim();
  else delete env.ANTHROPIC_MODEL;

  for (const [slotKey, modelVar, nameVar] of CLAUDE_SLOT_ENV) {
    const slot = draft.claude_slots[slotKey];
    const formatted = setOneM(slot.model_id, slot.support_1m);
    if (formatted) env[modelVar] = formatted;
    else delete env[modelVar];
    if (nameVar) {
      if (slot.display_name.trim()) env[nameVar] = slot.display_name.trim();
      else delete env[nameVar];
    }
  }

  if (draft.claude_flags.enable_tool_search) env.ENABLE_TOOL_SEARCH = "true";
  else delete env.ENABLE_TOOL_SEARCH;
  if (draft.claude_flags.disable_autoupdater) env.DISABLE_AUTOUPDATER = "1";
  else delete env.DISABLE_AUTOUPDATER;
  if (draft.claude_flags.disable_artifact) env.CLAUDE_CODE_DISABLE_ARTIFACT = "1";
  else delete env.CLAUDE_CODE_DISABLE_ARTIFACT;
  if (draft.claude_flags.disable_auto_mode_server) env.CLAUDE_CODE_AUTO_MODE_SERVER = "0";
  else delete env.CLAUDE_CODE_AUTO_MODE_SERVER;

  if (Object.keys(env).length > 0) root.env = env;
  else delete root.env;

  delete root.includeCoAuthoredBy;
  if (draft.claude_flags.hide_attribution) {
    root.attribution = { commit: "", pr: "", sessionUrl: false };
  } else {
    delete root.attribution;
  }
  return JSON.stringify(root, null, 2);
}

function buildCodexToml(draft: UpsertAgentProviderInput, existingKey: string): string {
  const managedTop = new Set([
    "model_provider",
    "model",
    "model_reasoning_effort",
    "model_context_window",
    "model_auto_compact_token_limit",
    "disable_response_storage",
  ]);
  const extraTop: string[] = [];
  const extraSections: string[] = [];
  let section = "";
  for (const line of draft.raw_config.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (trimmed.startsWith("[") && trimmed.endsWith("]")) {
      section = trimmed.slice(1, -1).trim();
      if (section !== "model_providers.custom") extraSections.push(line);
      continue;
    }
    if (!section) {
      const eq = trimmed.indexOf("=");
      if (eq > 0 && managedTop.has(trimmed.slice(0, eq).trim())) continue;
      if (trimmed) extraTop.push(line);
    } else if (section !== "model_providers.custom") {
      extraSections.push(line);
    }
  }

  const lines: string[] = ['model_provider = "custom"'];
  if (draft.model_id.trim()) lines.push(`model = "${draft.model_id.trim().replace(/"/g, '\\"')}"`);
  if (draft.reasoning_effort.trim()) {
    lines.push(`model_reasoning_effort = "${draft.reasoning_effort.trim().replace(/"/g, '\\"')}"`);
  }
  if (draft.codex_1m) {
    lines.push("model_context_window = 1000000");
    lines.push(`model_auto_compact_token_limit = ${draft.codex_compact_limit || 900_000}`);
  }
  lines.push("disable_response_storage = true");
  lines.push(...extraTop);
  lines.push("");
  lines.push("[model_providers.custom]");
  lines.push(`name = "${(draft.name.trim() || "custom").replace(/"/g, '\\"')}"`);
  lines.push(`base_url = "${draft.base_url.trim().replace(/"/g, '\\"')}"`);
  lines.push(`wire_api = "${draft.wire_protocol === "chat" ? "chat" : "responses"}"`);
  lines.push("requires_openai_auth = false");
  const token = draft.api_key.trim() || (existingKey ? "sk-***" : "");
  if (token) {
    lines.push(`experimental_bearer_token = "${token.replace(/"/g, '\\"')}"`);
  }
  if (extraSections.length > 0) {
    lines.push("");
    lines.push(...extraSections);
  }
  return lines.join("\n").trimEnd() + "\n";
}

function emptyDraft(agentId: AgentId): UpsertAgentProviderInput {
  const base: UpsertAgentProviderInput = {
    id: "",
    name: "",
    base_url: "",
    api_key: "",
    auth_field: "ANTHROPIC_AUTH_TOKEN",
    model_id: "",
    claude_slots: emptyClaudeSlots(),
    claude_flags: defaultClaudeFlags(agentId === "claude_code"),
    reasoning_effort: "",
    codex_1m: false,
    codex_compact_limit: 900_000,
    wire_protocol: agentId === "claude_code" ? "anthropic" : "responses",
    notes: "",
    raw_config: "",
  };
  return {
    ...base,
    raw_config: agentId === "claude_code" ? mergeClaudeJson(base, "") : buildCodexToml(base, ""),
  };
}

export function AgentProviderPage({ agentId }: { agentId: AgentId }) {
  const isClaude = agentId === "claude_code";
  const title = isClaude ? "Claude Code" : "Codex";
  const { models } = useAppStore();
  const existingGroups = useMemo(() => cursorModelGroups(models, "provider"), [models]);
  const message = useMessage();
  const [snapshot, setSnapshot] = useState<AgentToolSnapshot | null>(null);
  const [busy, setBusy] = useState(false);
  const [draft, setDraft] = useState<UpsertAgentProviderInput | null>(null);
  const [editingProvider, setEditingProvider] = useState<AgentProvider | null>(null);
  const [deleting, setDeleting] = useState<AgentProvider | null>(null);
  const [modelOptions, setModelOptions] = useState<string[]>([]);
  const [discovering, setDiscovering] = useState(false);
  const [quotas, setQuotas] = useState<Record<string, ProviderQuota>>({});
  const [refreshingQuotas, setRefreshingQuotas] = useState(false);
  const primaryModelBox = useRef<ComboboxHandle>(null);

  const report = useCallback(
    (cause: unknown) => message(cause instanceof Error ? cause.message : String(cause)),
    [message],
  );

  const refreshQuotas = useCallback(
    async (providerId?: string) => {
      setRefreshingQuotas(true);
      try {
        const list = await api.agentQuotas(agentId, providerId);
        setQuotas((prev) => {
          const next = providerId ? { ...prev } : {};
          for (const item of list) {
            next[item.provider_id] = item;
          }
          return next;
        });
      } catch (cause) {
        if (providerId) report(cause);
      } finally {
        setRefreshingQuotas(false);
      }
    },
    [agentId, report],
  );

  const load = useCallback(async () => {
    try {
      setSnapshot(await api.agentTool(agentId));
      void refreshQuotas();
    } catch (cause) {
      report(cause);
    }
  }, [agentId, refreshQuotas, report]);

  useEffect(() => {
    setQuotas({});
    void load();
  }, [load]);

  const mode: AgentMode = snapshot?.mode ?? "direct";

  const updateDraftSynced = useCallback(
    (updater: (current: UpsertAgentProviderInput) => UpsertAgentProviderInput) => {
      setDraft((current) => {
        if (!current) return current;
        const next = updater(current);
        const existingKey = editingProvider?.api_key ?? "";
        const raw_config = isClaude ? mergeClaudeJson(next, existingKey) : buildCodexToml(next, existingKey);
        return { ...next, raw_config };
      });
    },
    [editingProvider?.api_key, isClaude],
  );

  const switchTo = async (providerId: string, nextMode: AgentMode) => {
    setBusy(true);
    try {
      const next = await api.switchAgentProvider(agentId, { provider_id: providerId, mode: nextMode });
      setSnapshot(next);
      const picked = next.providers.find((p) => p.id === next.active_id);
      if (picked) {
        message(t("已切换到 {name}", { name: picked.name }));
      }
    } catch (cause) {
      report(cause);
    } finally {
      setBusy(false);
    }
  };

  const openAdd = () => {
    setEditingProvider(null);
    setModelOptions([]);
    setDraft(emptyDraft(agentId));
  };

  const openEdit = (provider: AgentProvider) => {
    setEditingProvider(provider);
    const slots = provider.claude_slots ?? emptyClaudeSlots();
    setModelOptions([
      ...new Set(
        [
          stripOneM(provider.model_id),
          slots.sonnet.model_id,
          slots.opus.model_id,
          slots.fable.model_id,
          slots.haiku.model_id,
          slots.subagent.model_id,
        ].filter(Boolean),
      ),
    ]);
    const loaded: UpsertAgentProviderInput = {
      id: provider.id,
      name: provider.name,
      base_url: provider.base_url,
      api_key: provider.api_key,
      auth_field: provider.auth_field || "ANTHROPIC_AUTH_TOKEN",
      model_id: provider.model_id,
      claude_slots: {
        sonnet: { ...slots.sonnet },
        opus: { ...slots.opus },
        fable: { ...slots.fable },
        haiku: { ...slots.haiku },
        subagent: { ...slots.subagent },
      },
      claude_flags: { ...defaultClaudeFlags(false), ...(provider.claude_flags ?? {}) },
      reasoning_effort: provider.reasoning_effort,
      codex_1m: Boolean(provider.codex_1m),
      codex_compact_limit: provider.codex_compact_limit ?? 900_000,
      wire_protocol: provider.wire_protocol || (isClaude ? "anthropic" : "responses"),
      notes: provider.notes,
      raw_config: provider.raw_config ?? "",
    };
    const syncedRaw = isClaude ? mergeClaudeJson(loaded, provider.api_key) : buildCodexToml(loaded, provider.api_key);
    setDraft({ ...loaded, raw_config: syncedRaw });
  };

  const applyExistingGroup = (group: CursorModelGroup) => {
    const sample = group.models[0];
    if (!sample) return;
    const groupModels = [...new Set(group.models.map((m) => m.model_id).filter(Boolean))];
    setModelOptions((prev) => [...new Set([...groupModels, ...prev])]);
    updateDraftSynced((current) => ({
      ...current,
      name: group.label,
      base_url: sample.base_url,
      api_key: sample.api_key || current.api_key,
      model_id: current.model_id || sample.model_id,
    }));
  };

  const discoverModels = async () => {
    if (!draft) return;
    const effectiveKey = draft.api_key.trim() || editingProvider?.api_key || "";
    if (!draft.base_url.trim() || !effectiveKey) {
      message(t("请先填写服务器地址和 API Key"));
      return;
    }
    setDiscovering(true);
    try {
      const result = await api.discoverModels({
        type: isClaude ? "anthropic" : "openai",
        base_url: draft.base_url.trim(),
        api_key: effectiveKey,
        custom_headers_enabled: false,
        custom_headers: {},
      });
      const unique = [...new Set(result.models)];
      setModelOptions(unique);
      if (unique.length > 0) {
        if (!isClaude) primaryModelBox.current?.openAll();
        message(t("已获取 {count} 个模型", { count: unique.length }));
      } else {
        message(t("未获取到可用模型"));
      }
    } catch (cause) {
      report(cause);
    } finally {
      setDiscovering(false);
    }
  };

  const updateSlot = (key: SlotKey, patch: Partial<ClaudeModelSlot>) => {
    updateDraftSynced((current) => ({
      ...current,
      claude_slots: {
        ...current.claude_slots,
        [key]: { ...current.claude_slots[key], ...patch },
      },
    }));
  };

  const quickSetAllClaudeSlots = () => {
    if (!draft) return;
    const slots = draft.claude_slots;
    const source =
      slots.sonnet.model_id.trim() ||
      slots.opus.model_id.trim() ||
      slots.fable.model_id.trim() ||
      slots.haiku.model_id.trim() ||
      slots.subagent.model_id.trim() ||
      stripOneM(draft.model_id).trim();
    if (!source) return;
    const base = stripOneM(source);
    const support1m =
      slots.sonnet.support_1m ||
      slots.opus.support_1m ||
      slots.fable.support_1m ||
      slots.haiku.support_1m ||
      hasOneM(draft.model_id);
    updateDraftSynced((current) => ({
      ...current,
      model_id: setOneM(base, support1m),
      claude_slots: {
        sonnet: { display_name: base, model_id: base, support_1m: support1m },
        opus: { display_name: base, model_id: base, support_1m: support1m },
        fable: { display_name: base, model_id: base, support_1m: support1m },
        haiku: { display_name: base, model_id: base, support_1m: support1m },
        subagent: { display_name: "", model_id: base, support_1m: support1m },
      },
    }));
    message(t("已将模型名称应用到所有角色"));
  };

  const updateFlag = (key: keyof ClaudeFlags, value: boolean) => {
    updateDraftSynced((current) => ({
      ...current,
      claude_flags: { ...current.claude_flags, [key]: value },
    }));
  };

  const handleClaudeJsonChange = (nextText: string) => {
    setDraft((current) => {
      if (!current) return current;
      const next: UpsertAgentProviderInput = { ...current, raw_config: nextText };
      try {
        const cfg = JSON.parse(nextText) as Record<string, unknown>;
        const env = (cfg.env && typeof cfg.env === "object" ? cfg.env : {}) as Record<string, unknown>;
        if (typeof env.ANTHROPIC_BASE_URL === "string") next.base_url = env.ANTHROPIC_BASE_URL;
        if (typeof env.ANTHROPIC_API_KEY === "string") {
          next.auth_field = "ANTHROPIC_API_KEY";
          if (env.ANTHROPIC_API_KEY !== "sk-***") next.api_key = env.ANTHROPIC_API_KEY;
        } else if (typeof env.ANTHROPIC_AUTH_TOKEN === "string") {
          next.auth_field = "ANTHROPIC_AUTH_TOKEN";
          if (env.ANTHROPIC_AUTH_TOKEN !== "sk-***") next.api_key = env.ANTHROPIC_AUTH_TOKEN;
        }
        if (typeof env.ANTHROPIC_MODEL === "string") next.model_id = env.ANTHROPIC_MODEL;
        const attr = cfg.attribution as Record<string, unknown> | undefined;
        next.claude_flags = {
          hide_attribution: Boolean(attr && attr.commit === "" && attr.pr === "" && attr.sessionUrl === false),
          enable_tool_search: env.ENABLE_TOOL_SEARCH === "true" || env.ENABLE_TOOL_SEARCH === "1",
          disable_autoupdater: env.DISABLE_AUTOUPDATER === "1" || env.DISABLE_AUTOUPDATER === 1,
          disable_artifact: env.CLAUDE_CODE_DISABLE_ARTIFACT === "1" || env.CLAUDE_CODE_DISABLE_ARTIFACT === 1,
          disable_auto_mode_server:
            env.CLAUDE_CODE_AUTO_MODE_SERVER === "0" || env.CLAUDE_CODE_AUTO_MODE_SERVER === 0,
        };
      } catch {
        // Allow intermediate invalid JSON while user is typing.
      }
      return next;
    });
  };

  const handleCodexTomlChange = (nextText: string) => {
    setDraft((current) => {
      if (!current) return current;
      const next: UpsertAgentProviderInput = { ...current, raw_config: nextText };
      const strMatch = (key: string) => {
        const m = new RegExp(`^\\s*${key}\\s*=\\s*"([^"]*)"`, "m").exec(nextText);
        return m ? m[1] : null;
      };
      const intMatch = (key: string) => {
        const m = new RegExp(`^\\s*${key}\\s*=\\s*(\\d+)`, "m").exec(nextText);
        return m ? Number.parseInt(m[1], 10) : null;
      };
      const model = strMatch("model");
      if (model !== null) next.model_id = model;
      const effort = strMatch("model_reasoning_effort");
      if (effort !== null) next.reasoning_effort = effort;
      const baseUrl = strMatch("base_url");
      if (baseUrl !== null) next.base_url = baseUrl;
      const wireApi = strMatch("wire_api");
      if (wireApi === "chat" || wireApi === "responses") next.wire_protocol = wireApi;
      const ctx = intMatch("model_context_window");
      next.codex_1m = ctx === 1_000_000;
      const compact = intMatch("model_auto_compact_token_limit");
      if (compact !== null) next.codex_compact_limit = compact;
      return next;
    });
  };

  const saveDraft = async () => {
    if (!draft || !draft.name.trim()) {
      message(t("请填写供应商名称"));
      return;
    }
    if (isClaude && draft.raw_config.trim()) {
      try {
        JSON.parse(draft.raw_config);
      } catch {
        message(t("配置 JSON 格式不正确，请检查后再保存"));
        return;
      }
    }
    setBusy(true);
    try {
      const next = await api.upsertAgentProvider(agentId, draft);
      setSnapshot(next);
      setDraft(null);
      setEditingProvider(null);
      message(draft.id ? t("供应商已更新") : t("供应商已添加"));
    } catch (cause) {
      report(cause);
    } finally {
      setBusy(false);
    }
  };

  const confirmDelete = async () => {
    if (!deleting) return;
    setBusy(true);
    try {
      const next = await api.deleteAgentProvider(agentId, deleting.id);
      setSnapshot(next);
      setDeleting(null);
      message(t("供应商已删除"));
    } catch (cause) {
      report(cause);
    } finally {
      setBusy(false);
    }
  };

  const providerBrandIconSrc = (provider: AgentProvider): string | null => {
    if (provider.is_official) return null;
    const hay = `${provider.base_url} ${provider.name}`.toLowerCase();
    if (hay.includes("queryone")) return queryoneIconUrl;
    if (hay.includes("deepseek")) return deepseekIconUrl;
    if (hay.includes("volces") || hay.includes("volcengine") || hay.includes("火山")) return huoshanIconUrl;
    if (hay.includes("moonshot") || hay.includes("kimi")) return kimiIconUrl;
    if (hay.includes("bigmodel") || hay.includes("zhipu")) return zhipuIconUrl;
    if (hay.includes("minimax")) return minimaxIconUrl;
    return null;
  };

  const canDiscover = Boolean(draft && draft.base_url.trim() && (draft.api_key.trim() || editingProvider?.api_key));
  const canQuickSet = Boolean(
    draft &&
      (draft.model_id.trim() ||
        draft.claude_slots.sonnet.model_id.trim() ||
        draft.claude_slots.opus.model_id.trim() ||
        draft.claude_slots.fable.model_id.trim() ||
        draft.claude_slots.haiku.model_id.trim() ||
        draft.claude_slots.subagent.model_id.trim()),
  );

  const content = (
    <div className={styles.page}>
      <PageActions position="left">
        <div className={styles.groupActions} role="radiogroup" aria-label={t("接入模式")}>
          <button
            type="button"
            role="radio"
            aria-checked={mode === "direct"}
            aria-pressed={mode === "direct"}
            disabled={busy || !snapshot}
            onClick={() => snapshot && void switchTo(snapshot.active_id, "direct")}
          >
            {t("直连")}
          </button>
          <button
            type="button"
            role="radio"
            aria-checked={mode === "gateway"}
            aria-pressed={mode === "gateway"}
            disabled={busy || !snapshot}
            onClick={() => snapshot && void switchTo(snapshot.active_id, "gateway")}
          >
            {t("路由")}
          </button>
        </div>
      </PageActions>
      <PageActions>
        <TooltipTrigger label={t("刷新余额与用量")}>
          <button
            type="button"
            className={controls.iconButton}
            aria-label={t("刷新余额与用量")}
            disabled={busy || refreshingQuotas}
            onClick={() => void refreshQuotas()}
          >
            <Icon icon={refreshIcon} size="1.15em" />
          </button>
        </TooltipTrigger>
        <TooltipTrigger label={t("添加供应商")}>
          <button
            type="button"
            className={controls.iconButton}
            aria-label={t("添加供应商")}
            disabled={busy}
            onClick={openAdd}
          >
            <Icon icon={addIcon} size="1.15em" />
          </button>
        </TooltipTrigger>
      </PageActions>

      <div className={styles.providerList}>
        {(snapshot?.providers ?? []).map((provider) => {
          const active = provider.id === snapshot?.active_id;
          const initial = (provider.name.trim()[0] ?? "Q").toUpperCase();
          const iconSrc = providerBrandIconSrc(provider);
          const slots = provider.claude_slots;
          const quota = quotas[provider.id];
          const slotSummary = isClaude
            ? [
                provider.model_id,
                slots?.sonnet.model_id && `S:${slots.sonnet.model_id}`,
                slots?.opus.model_id && `O:${slots.opus.model_id}`,
                slots?.haiku.model_id && `H:${slots.haiku.model_id}`,
              ].filter(Boolean)
            : [provider.model_id, provider.reasoning_effort, provider.codex_1m ? "1M" : ""].filter(Boolean);
          const windowLabel = (w: QuotaWindow) => {
            if (w.label === "5h") return t("5小时");
            if (w.label === "weekly") return t("周");
            if (w.label === "daily") return t("日");
            if (w.label === "monthly") return t("月");
            return w.label;
          };
          const formatReset = (iso: string | null) => {
            if (!iso) return "";
            const ms = Date.parse(iso);
            if (!Number.isFinite(ms)) return "";
            const diffMin = Math.max(0, Math.round((ms - Date.now()) / 60_000));
            if (diffMin < 60) return t("{m}分钟后重置", { m: diffMin });
            const hours = Math.floor(diffMin / 60);
            if (hours < 24) return t("{h}小时后重置", { h: hours });
            const days = Math.floor(hours / 24);
            return t("{d}天后重置", { d: days });
          };
          const balanceText = (() => {
            if (!quota || quota.status !== "ok" || quota.balance === null) return null;
            const unit = quota.unit === "USD" || !quota.unit ? "$" : `${quota.unit} `;
            const val = quota.balance.toFixed(2);
            if (quota.limit !== null && quota.limit > 0) {
              return `${unit}${val} / ${unit}${quota.limit.toFixed(2)}`;
            }
            return `${unit}${val}`;
          })();
          return (
            <Card key={provider.id} className={styles.providerCard}>
              <div className={styles.providerRow}>
                <div className={styles.providerMain}>
                  {iconSrc
                    ? <Icon src={iconSrc} size="1.2em" />
                    : provider.is_official
                    ? <Icon icon={isClaude ? claudeIcon : openAiIcon} size="1.15em" />
                    : <span className={styles.initialDot}>{initial}</span>}
                  <div className={styles.providerCopy}>
                    <div className={styles.providerTitleRow}>
                      <strong>{provider.name}</strong>
                      {provider.is_official && <span className={styles.officialTag}>{t("官方")}</span>}
                      {quota?.status === "ok" && quota.plan_label && (
                        <span className={styles.planTag}>{quota.plan_label}</span>
                      )}
                      {balanceText && (
                        <span className={styles.balanceTag}>{t("余额 {amount}", { amount: balanceText })}</span>
                      )}
                      {slotSummary.slice(0, 3).map((tag) => (
                        <code key={tag} className={styles.modelTag}>{tag}</code>
                      ))}
                    </div>
                    <small>
                      {provider.is_official
                        ? quota?.status === "not_logged_in" && quota.message
                          ? `${officialHintFor(agentId)} · ${quota.message}`
                          : officialHintFor(agentId)
                        : provider.notes || provider.base_url || t("未填写接口地址")}
                    </small>
                    {quota?.status === "ok" && quota.windows.length > 0 && (
                      <div className={styles.quotaRow}>
                        {quota.windows.map((w) => {
                          const rem = Math.round(w.remaining_percent);
                          const resetHint = formatReset(w.reset_at);
                          return (
                            <div
                              key={w.label}
                              className={styles.quotaPill}
                              title={resetHint || undefined}
                            >
                              <span className={styles.quotaName}>{windowLabel(w)}</span>
                              <span className={styles.quotaBar}>
                                <span
                                  className={styles.quotaFill}
                                  style={{ width: `${Math.max(0, Math.min(100, rem))}%` }}
                                  data-low={rem <= 20 ? "true" : undefined}
                                />
                              </span>
                              <span className={styles.quotaPct}>{rem}%</span>
                              {resetHint && <span className={styles.quotaReset}>{resetHint}</span>}
                            </div>
                          );
                        })}
                      </div>
                    )}
                  </div>
                </div>

                <div className={styles.providerActions}>
                  <TooltipTrigger label={t("刷新")}>
                    <button
                      type="button"
                      className={styles.actionLink}
                      aria-label={t("刷新")}
                      disabled={busy || refreshingQuotas}
                      onClick={() => void refreshQuotas(provider.id)}
                    >
                      <Icon icon={refreshIcon} size="1em" />
                    </button>
                  </TooltipTrigger>
                  {active ? (
                    <span className={styles.inUseTag}>
                      <span className={styles.dot} aria-hidden="true" />
                      {t("使用中")}
                    </span>
                  ) : (
                    <Button
                      size="small"
                      disabled={busy}
                      onClick={() => void switchTo(provider.id, mode)}
                    >
                      {t("启用")}
                    </Button>
                  )}
                  {!provider.is_official && (
                    <>
                      <button
                        type="button"
                        className={styles.actionLink}
                        disabled={busy}
                        onClick={() => openEdit(provider)}
                      >
                        <Icon icon={editIcon} size="1em" />
                        {t("编辑")}
                      </button>
                      <button
                        type="button"
                        className={`${styles.actionLink} ${styles.dangerBtn}`}
                        aria-label={t("删除")}
                        disabled={busy}
                        onClick={() => setDeleting(provider)}
                      >
                        <Icon icon={trashIcon} size="1em" />
                      </button>
                    </>
                  )}
                </div>
              </div>
            </Card>
          );
        })}
      </div>

      <Modal
        wide
        fullHeight
        open={draft !== null}
        title={draft?.id ? t("编辑供应商") : t("添加供应商")}
        busy={busy}
        onClose={() => { if (!busy) { setDraft(null); setEditingProvider(null); } }}
        onSubmit={() => void saveDraft()}
        submitLabel={t("保存")}
      >
        {draft && (
          <div className={cursorStyles.editor}>
            {existingGroups.length > 0 && (
              <div className={presetStyles.presets}>
                <span className={presetStyles.label}>{t("已有分组")}</span>
                <div className={presetStyles.chips}>
                  {existingGroups.map((group) => {
                    const sample = group.models[0];
                    const active = Boolean(draft.base_url.trim() && sample && sample.base_url.trim() === draft.base_url.trim());
                    return (
                      <button
                        key={group.key}
                        type="button"
                        className={presetStyles.chip}
                        data-active={active || undefined}
                        onClick={() => applyExistingGroup(group)}
                      >
                        {group.iconSrc && <Icon src={group.iconSrc} size="1.15em" />}
                        {!group.iconSrc && group.icon && <Icon icon={group.icon} size="1.15em" />}
                        <span>{group.label}</span>
                      </button>
                    );
                  })}
                </div>
              </div>
            )}

            <div className={cursorStyles.grid}>
              <FormField label={t("供应商名称")}>
                <TextInput
                  value={draft.name}
                  placeholder="QueryOne API"
                  onChange={(e) => updateDraftSynced((c) => ({ ...c, name: e.target.value }))}
                />
              </FormField>

              <FormField label={t("备注")}>
                <TextInput
                  value={draft.notes}
                  placeholder={t("例如：公司专用账号")}
                  onChange={(e) => setDraft({ ...draft, notes: e.target.value })}
                />
              </FormField>

              <FormField label={t("请求地址")}>
                <TextInput
                  value={draft.base_url}
                  placeholder={isClaude ? "https://api.anthropic.com" : "https://your-api-endpoint.com/v1"}
                  spellCheck={false}
                  onChange={(e) => updateDraftSynced((c) => ({ ...c, base_url: e.target.value }))}
                />
              </FormField>

              <FormField label="API Key" hint={draft.id ? t("留空表示保持原有密钥不变") : undefined}>
                <SecretTextInput
                  value={draft.api_key}
                  placeholder="sk-xxxxxx"
                  autoComplete="off"
                  onChange={(e) => updateDraftSynced((c) => ({ ...c, api_key: e.target.value }))}
                />
              </FormField>

              {isClaude ? (
                <FormField label={t("认证字段")} className={cursorStyles.fullWidth}>
                  <Select
                    ariaLabel={t("认证字段")}
                    value={draft.auth_field}
                    options={[
                      { value: "ANTHROPIC_AUTH_TOKEN", label: "ANTHROPIC_AUTH_TOKEN" },
                      { value: "ANTHROPIC_API_KEY", label: "ANTHROPIC_API_KEY" },
                    ]}
                    onChange={(auth_field) => updateDraftSynced((c) => ({ ...c, auth_field }))}
                  />
                </FormField>
              ) : (
                <>
                  <FormField label={t("上游格式")}>
                    <Select
                      ariaLabel={t("上游格式")}
                      value={draft.wire_protocol}
                      options={[
                        { value: "responses", label: t("Responses (原生)") },
                        { value: "chat", label: "Chat Completions" },
                      ]}
                      onChange={(wire_protocol) => updateDraftSynced((c) => ({ ...c, wire_protocol }))}
                    />
                  </FormField>

                  <FormField label={t("推理强度")} hint="model_reasoning_effort">
                    <Select
                      ariaLabel={t("推理强度")}
                      value={draft.reasoning_effort}
                      options={[
                        { value: "", label: t("默认") },
                        { value: "low", label: "low" },
                        { value: "medium", label: "medium" },
                        { value: "high", label: "high" },
                        { value: "xhigh", label: "xhigh" },
                      ]}
                      onChange={(reasoning_effort) => updateDraftSynced((c) => ({ ...c, reasoning_effort }))}
                    />
                  </FormField>
                </>
              )}
            </div>

            {isClaude ? (
              <>
                <div className={styles.sectionBlock}>
                  <div className={styles.sectionHead}>
                    <strong>{t("模型映射")}</strong>
                    <div className={styles.sectionActions}>
                      <Button
                        size="small"
                        disabled={!canQuickSet}
                        onClick={quickSetAllClaudeSlots}
                      >
                        {t("一键设置")}
                      </Button>
                      <Button
                        size="small"
                        disabled={discovering || !canDiscover}
                        onClick={() => void discoverModels()}
                      >
                        {discovering ? t("获取中…") : t("获取模型列表")}
                      </Button>
                    </div>
                  </div>

                  <div className={styles.slotTable}>
                    <div className={styles.slotHead}>
                      <span>{t("模型角色")}</span>
                      <span>{t("显示名称")}</span>
                      <span>{t("实际请求模型")}</span>
                      <span>{t("声明 1M")}</span>
                    </div>
                    {CLAUDE_SLOT_ROWS.map((row) => {
                      const slot = draft.claude_slots[row.key];
                      return (
                        <div key={row.key} className={styles.slotRow}>
                          <div className={styles.slotRoleBox}>{row.label}</div>
                          {row.hideDisplayName ? (
                            <div className={styles.slotMutedBox}>{t("不显示在 /model 菜单")}</div>
                          ) : (
                            <TextInput
                              value={slot.display_name}
                              placeholder={slot.model_id || row.label}
                              onChange={(e) => updateSlot(row.key, { display_name: e.target.value })}
                            />
                          )}
                          <Combobox
                            placeholder={row.placeholder}
                            value={slot.model_id}
                            options={modelOptions}
                            onChange={(model_id) => {
                              const shouldSyncDisplay =
                                !row.hideDisplayName &&
                                (!slot.display_name.trim() ||
                                  stripOneM(slot.display_name).trim() === stripOneM(slot.model_id).trim());
                              updateSlot(
                                row.key,
                                shouldSyncDisplay ? { model_id, display_name: model_id } : { model_id },
                              );
                            }}
                          />
                          <div className={styles.slotCheck}>
                            <Checkbox
                              checked={slot.support_1m}
                              label="1M"
                              onChange={(support_1m) => updateSlot(row.key, { support_1m })}
                            />
                          </div>
                        </div>
                      );
                    })}
                  </div>

                  <FormField label={t("默认兜底模型")} hint="ANTHROPIC_MODEL">
                    <div className={styles.fallbackRow}>
                      <Combobox
                        ref={primaryModelBox}
                        placeholder="claude-sonnet-4-6"
                        value={stripOneM(draft.model_id)}
                        options={modelOptions}
                        onChange={(value) =>
                          updateDraftSynced((c) => ({ ...c, model_id: setOneM(value, hasOneM(c.model_id)) }))
                        }
                      />
                      <Checkbox
                        checked={hasOneM(draft.model_id)}
                        label="1M"
                        onChange={(checked) =>
                          updateDraftSynced((c) => ({ ...c, model_id: setOneM(c.model_id, checked) }))
                        }
                      />
                    </div>
                  </FormField>
                </div>

                <div className={styles.sectionBlock}>
                  <div className={styles.sectionHead}>
                    <strong>{t("配置 JSON (settings.json)")}</strong>
                  </div>
                  <div className={styles.flagsGrid}>
                    <Checkbox
                      checked={draft.claude_flags.hide_attribution}
                      label={t("隐藏 AI 署名")}
                      onChange={(v) => updateFlag("hide_attribution", v)}
                    />
                    <Checkbox
                      checked={draft.claude_flags.enable_tool_search}
                      label={t("启用 Tool Search")}
                      onChange={(v) => updateFlag("enable_tool_search", v)}
                    />
                    <Checkbox
                      checked={draft.claude_flags.disable_autoupdater}
                      label={t("禁用自动升级")}
                      onChange={(v) => updateFlag("disable_autoupdater", v)}
                    />
                    <Checkbox
                      checked={draft.claude_flags.disable_artifact}
                      label={t("禁用 Artifact 工具")}
                      onChange={(v) => updateFlag("disable_artifact", v)}
                    />
                    <Checkbox
                      checked={draft.claude_flags.disable_auto_mode_server}
                      label={t("关闭 auto mode 服务端检查")}
                      onChange={(v) => updateFlag("disable_auto_mode_server", v)}
                    />
                  </div>
                  <JsonEditor
                    value={draft.raw_config}
                    height={220}
                    ariaLabel="Claude settings.json"
                    onChange={handleClaudeJsonChange}
                  />
                </div>
              </>
            ) : (
              <>
                <div className={styles.sectionBlock}>
                  <FormField label={t("默认模型")} hint="config.toml -> model">
                    <div className={styles.modelPicker}>
                      <Combobox
                        ref={primaryModelBox}
                        placeholder="gpt-5.4"
                        value={draft.model_id}
                        options={modelOptions}
                        onChange={(model_id) => updateDraftSynced((c) => ({ ...c, model_id }))}
                      />
                      <Button
                        disabled={discovering || !canDiscover}
                        onClick={() => void discoverModels()}
                      >
                        {discovering ? t("获取中…") : t("获取模型列表")}
                      </Button>
                    </div>
                  </FormField>
                </div>

                <div className={styles.sectionBlock}>
                  <div className={styles.sectionHead}>
                    <strong>config.toml (TOML)</strong>
                  </div>
                  <div className={styles.inlineContextRow}>
                    <Checkbox
                      checked={draft.codex_1m}
                      label={t("1M 上下文窗口")}
                      onChange={(codex_1m) => updateDraftSynced((c) => ({ ...c, codex_1m }))}
                    />
                    <label className={styles.compactLimitLabel}>
                      <span>{t("自动压缩阈值")}</span>
                      <input
                        type="text"
                        inputMode="numeric"
                        className={styles.compactInput}
                        disabled={!draft.codex_1m}
                        value={String(draft.codex_compact_limit ?? 900_000)}
                        onChange={(e) => {
                          const n = Number.parseInt(e.target.value.replace(/\D+/g, ""), 10);
                          updateDraftSynced((c) => ({
                            ...c,
                            codex_compact_limit: Number.isFinite(n) && n > 0 ? n : 900_000,
                          }));
                        }}
                      />
                    </label>
                  </div>
                  <textarea
                    className={styles.tomlEditor}
                    aria-label="Codex config.toml"
                    spellCheck={false}
                    rows={10}
                    value={draft.raw_config}
                    onChange={(e) => handleCodexTomlChange(e.target.value)}
                  />
                </div>
              </>
            )}
          </div>
        )}
      </Modal>

      <ConfirmDialog
        open={deleting !== null}
        title={t("删除供应商？")}
        busy={busy}
        cancelLabel={t("取消")}
        confirmLabel={t("删除")}
        onCancel={() => setDeleting(null)}
        onConfirm={() => void confirmDelete()}
      >
        {t("确定删除供应商「{name}」吗？若当前正在使用它，将自动切回官方默认配置。", { name: deleting?.name ?? "" })}
      </ConfirmDialog>
    </div>
  );

  return <PageContent title={title} sections={[{ key: `agent-${agentId}`, estimatedHeight: 680, content }]} />;
}
