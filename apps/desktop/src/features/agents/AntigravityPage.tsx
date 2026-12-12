//! Unified Antigravity CLI configuration page matching Claude Code & Codex QueryOne layout.
import { useCallback, useEffect, useState } from "react";
import {
  api,
  type AgentProvider,
  type AgentToolSnapshot,
  type AntigravitySnapshot,
  type UpsertAgentProviderInput,
} from "../../shared/api";
import antigravityIconUrl from "../../shared/assets/icons/antigravity.svg";
import { PageActions } from "../../shell/PageActions";
import { PageContent } from "../../shell/layout/PageContent";
import { Button } from "../../shared/ui/Button";
import { Card } from "../../shared/ui/Card";
import { ConfirmDialog } from "../../shared/ui/ConfirmDialog";
import controls from "../../shared/ui/Controls.module.scss";
import { FormField, TextInput } from "../../shared/ui/FormControls";
import { Icon } from "../../shared/ui/Icon";
import { JsonEditor } from "../../shared/ui/JsonEditor";
import { Modal } from "../../shared/ui/Modal";
import { TooltipTrigger } from "../../shared/ui/TooltipTrigger";
import { addIcon, editIcon, refreshIcon, trashIcon } from "../../shared/ui/icons";
import { useMessage } from "../../shared/ui/message";
import { CliStatusBar } from "./CliStatusBar";
import styles from "./AgentProviderPage.module.scss";

function emptySlots() {
  const s = { display_name: "", model_id: "", support_1m: false };
  return { sonnet: { ...s }, opus: { ...s }, fable: { ...s }, haiku: { ...s }, subagent: { ...s } };
}

function emptyFlags() {
  return {
    hide_attribution: false,
    enable_tool_search: false,
    disable_autoupdater: false,
    disable_artifact: false,
    disable_auto_mode_server: false,
  };
}

function buildPresetJson(rawConfig: string, modelId: string): string {
  let root: Record<string, unknown> = {};
  if (rawConfig.trim()) {
    try {
      const parsed = JSON.parse(rawConfig);
      if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
        root = { ...(parsed as Record<string, unknown>) };
      }
    } catch {
      // Keep rebuilding while user edits structured fields.
    }
  }
  delete root.gateway;
  const trimmed = modelId.trim();
  if (trimmed) {
    const models =
      root.models && typeof root.models === "object" && !Array.isArray(root.models)
        ? { ...(root.models as Record<string, unknown>) }
        : {};
    models.default = trimmed;
    root.models = models;
  }
  return JSON.stringify(root, null, 2);
}

function emptyDraft(): UpsertAgentProviderInput {
  const model = "gemini-3-pro";
  return {
    id: "",
    name: "",
    base_url: "",
    api_key: "",
    auth_field: "",
    model_id: model,
    claude_slots: emptySlots(),
    claude_flags: emptyFlags(),
    reasoning_effort: "",
    codex_1m: false,
    codex_compact_limit: null,
    wire_protocol: "oauth",
    notes: "",
    raw_config: buildPresetJson("{}", model),
  };
}

export function AntigravityPage() {
  const message = useMessage();
  const [toolSnapshot, setToolSnapshot] = useState<AgentToolSnapshot | null>(null);
  const [localSnapshot, setLocalSnapshot] = useState<AntigravitySnapshot | null>(null);
  const [busy, setBusy] = useState(false);
  const [draft, setDraft] = useState<UpsertAgentProviderInput | null>(null);
  const [deleting, setDeleting] = useState<AgentProvider | null>(null);
  const [editingLocal, setEditingLocal] = useState(false);
  const [localModel, setLocalModel] = useState("");
  const [localJson, setLocalJson] = useState("{}");

  const report = useCallback(
    (cause: unknown) => message(cause instanceof Error ? cause.message : String(cause)),
    [message],
  );

  const load = useCallback(async () => {
    try {
      const [tool, local] = await Promise.all([
        api.agentTool("antigravity"),
        api.antigravityConfig(),
      ]);
      setToolSnapshot(tool);
      setLocalSnapshot(local);
    } catch (cause) {
      report(cause);
    }
  }, [report]);

  useEffect(() => {
    void load();
  }, [load]);

  useEffect(() => {
    const onGlobalRefresh = () => {
      void load();
    };
    window.addEventListener("byok:refresh", onGlobalRefresh);
    return () => window.removeEventListener("byok:refresh", onGlobalRefresh);
  }, [load]);

  const switchTo = async (providerId: string) => {
    setBusy(true);
    try {
      const next = await api.switchAgentProvider("antigravity", {
        provider_id: providerId,
        mode: "direct",
      });
      setToolSnapshot(next);
      setLocalSnapshot(await api.antigravityConfig());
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
    setDraft(emptyDraft());
  };

  const openEdit = (provider: AgentProvider) => {
    setDraft({
      id: provider.id,
      name: provider.name,
      base_url: "",
      api_key: "",
      auth_field: "",
      model_id: provider.model_id,
      claude_slots: emptySlots(),
      claude_flags: emptyFlags(),
      reasoning_effort: provider.reasoning_effort,
      codex_1m: false,
      codex_compact_limit: null,
      wire_protocol: "oauth",
      notes: provider.notes,
      raw_config: buildPresetJson(provider.raw_config || "{}", provider.model_id),
    });
  };

  const openLocalEditor = () => {
    setLocalModel(localSnapshot?.default_model ?? "");
    setLocalJson(localSnapshot?.config_json ?? "{}");
    setEditingLocal(true);
  };

  const saveLocalConfig = async () => {
    try {
      JSON.parse(localJson);
    } catch {
      message(t("配置 JSON 格式不正确，请检查后再保存"));
      return;
    }
    setBusy(true);
    try {
      const saved = await api.saveAntigravityConfig({
        config_json: localJson,
        default_model: localModel.trim(),
      });
      setLocalSnapshot(saved);
      setToolSnapshot(await api.agentTool("antigravity"));
      setEditingLocal(false);
      message(t("Antigravity 配置已保存"));
    } catch (cause) {
      report(cause);
    } finally {
      setBusy(false);
    }
  };

  const saveDraft = async () => {
    if (!draft || !draft.name.trim()) {
      message(t("请填写供应商名称"));
      return;
    }
    if (draft.raw_config.trim()) {
      try {
        JSON.parse(draft.raw_config);
      } catch {
        message(t("配置 JSON 格式不正确，请检查后再保存"));
        return;
      }
    }
    setBusy(true);
    try {
      const next = await api.upsertAgentProvider("antigravity", draft);
      setToolSnapshot(next);
      setLocalSnapshot(await api.antigravityConfig());
      setDraft(null);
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
      const next = await api.deleteAgentProvider("antigravity", deleting.id);
      setToolSnapshot(next);
      setDeleting(null);
      message(t("供应商已删除"));
    } catch (cause) {
      report(cause);
    } finally {
      setBusy(false);
    }
  };

  const updateDraftJsonSynced = (updater: (current: UpsertAgentProviderInput) => UpsertAgentProviderInput) => {
    setDraft((current) => {
      if (!current) return current;
      const next = updater(current);
      return { ...next, raw_config: buildPresetJson(next.raw_config, next.model_id) };
    });
  };

  const handleDraftJsonChange = (nextText: string) => {
    setDraft((current) => {
      if (!current) return current;
      const next = { ...current, raw_config: nextText };
      try {
        const parsed = JSON.parse(nextText) as { models?: { default?: unknown } };
        if (typeof parsed?.models?.default === "string") {
          next.model_id = parsed.models.default;
        }
      } catch {
        // Allow intermediate invalid JSON while typing.
      }
      return next;
    });
  };

  const providers = toolSnapshot?.providers ?? [];

  const content = (
    <div className={styles.page}>
      <PageActions position="left">
        <div className={styles.groupActions} role="group" aria-label={t("接入模式")}>
          <button type="button" aria-pressed="true" disabled>
            CLI · OAuth
          </button>
        </div>
      </PageActions>
      <PageActions>
        <TooltipTrigger label={t("添加配置方案")}>
          <button
            type="button"
            className={controls.iconButton}
            aria-label={t("添加配置方案")}
            disabled={busy}
            onClick={openAdd}
          >
            <Icon icon={addIcon} size="1.15em" />
          </button>
        </TooltipTrigger>
      </PageActions>

      <CliStatusBar toolId="antigravity" label="Antigravity CLI" />

      <div className={styles.providerList}>
        {providers.map((provider) => {
          const active = provider.id === toolSnapshot?.active_id;
          const initial = (provider.name.trim()[0] ?? "A").toUpperCase();
          const effectiveModel = provider.is_official
            ? localSnapshot?.default_model || toolSnapshot?.status.live_model || ""
            : provider.model_id;
          return (
            <Card key={provider.id} className={styles.providerCard}>
              <div className={styles.providerRow}>
                <div className={styles.providerMain}>
                  <span className={styles.providerIcon}>
                    {provider.is_official ? (
                      <Icon src={antigravityIconUrl} size="1.25em" />
                    ) : (
                      <span className={styles.initialDot}>{initial}</span>
                    )}
                  </span>
                  <div className={styles.providerCopy}>
                    <div className={styles.providerTitleRow}>
                      <strong>{provider.name}</strong>
                      {provider.is_official && <span className={styles.officialTag}>{t("官方")}</span>}
                      <span className={styles.officialTag}>OAuth</span>
                    </div>
                    {effectiveModel && (
                      <div className={styles.modelTagRow}>
                        <code className={styles.modelTag}>{effectiveModel}</code>
                      </div>
                    )}
                    <small>
                      {provider.is_official
                        ? localSnapshot?.config_path || t("账号随 Antigravity CLI 当前 OAuth 登录变化")
                        : provider.notes || localSnapshot?.config_path || t("写入本地 Antigravity CLI 配置")}
                    </small>
                  </div>
                </div>

                <div className={styles.providerActions}>
                  <TooltipTrigger label={t("刷新")}>
                    <button
                      type="button"
                      className={styles.actionLink}
                      aria-label={t("刷新")}
                      disabled={busy}
                      onClick={() => void load()}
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
                    <Button size="small" disabled={busy} onClick={() => void switchTo(provider.id)}>
                      {t("启用")}
                    </Button>
                  )}
                  <TooltipTrigger label={provider.is_official ? t("编辑本地配置") : t("编辑")}>
                    <button
                      type="button"
                      className={styles.actionLink}
                      aria-label={provider.is_official ? t("编辑本地配置") : t("编辑")}
                      disabled={busy}
                      onClick={() => (provider.is_official ? openLocalEditor() : openEdit(provider))}
                    >
                      <Icon icon={editIcon} size="1em" />
                    </button>
                  </TooltipTrigger>
                  {!provider.is_official && (
                    <TooltipTrigger label={t("删除")}>
                      <button
                        type="button"
                        className={styles.actionLink}
                        aria-label={t("删除")}
                        disabled={busy}
                        onClick={() => setDeleting(provider)}
                      >
                        <Icon icon={trashIcon} size="1em" />
                      </button>
                    </TooltipTrigger>
                  )}
                </div>
              </div>
            </Card>
          );
        })}
      </div>

      <Modal
        open={editingLocal}
        title={t("Antigravity 本地配置")}
        wide
        busy={busy}
        closeLabel={t("取消")}
        submitLabel={t("保存配置")}
        onClose={() => !busy && setEditingLocal(false)}
        onSubmit={() => void saveLocalConfig()}
      >
        <div className={styles.modalBody}>
          {localSnapshot?.config_path && (
            <code className={styles.pathCode}>{localSnapshot.config_path}</code>
          )}
          <FormField label={t("默认模型")} hint="models.default">
            <TextInput
              value={localModel}
              placeholder="gemini-3-pro"
              spellCheck={false}
              onChange={(e) => {
                const nextModel = e.target.value;
                setLocalModel(nextModel);
                setLocalJson((prev) => buildPresetJson(prev, nextModel));
              }}
            />
          </FormField>
          <FormField
            label="config.json"
            hint={t("保存时自动保留 userSettings / plugins / sidecars，不写入第三方 API 网关")}
          >
            <JsonEditor
              value={localJson}
              height={320}
              ariaLabel="Antigravity config.json"
              onChange={(text) => {
                setLocalJson(text);
                try {
                  const parsed = JSON.parse(text) as { models?: { default?: unknown } };
                  if (typeof parsed?.models?.default === "string") {
                    setLocalModel(parsed.models.default);
                  }
                } catch {
                  // Allow intermediate invalid JSON while typing.
                }
              }}
            />
          </FormField>
        </div>
      </Modal>

      <Modal
        open={draft !== null}
        title={draft?.id ? t("编辑配置方案") : t("添加配置方案")}
        wide
        busy={busy}
        closeLabel={t("取消")}
        submitLabel={t("保存")}
        onClose={() => !busy && setDraft(null)}
        onSubmit={() => void saveDraft()}
      >
        {draft && (
          <div className={styles.modalBody}>
            <FormField label={t("方案名称")}>
              <TextInput
                value={draft.name}
                placeholder={t("例如：Gemini 3 Pro 日常")}
                onChange={(e) => setDraft({ ...draft, name: e.target.value })}
              />
            </FormField>
            <FormField label={t("默认模型")} hint="models.default">
              <TextInput
                value={draft.model_id}
                placeholder="gemini-3-pro"
                spellCheck={false}
                onChange={(e) => updateDraftJsonSynced((cur) => ({ ...cur, model_id: e.target.value }))}
              />
            </FormField>
            <FormField label={t("备注")}>
              <TextInput
                value={draft.notes}
                placeholder={t("可选，用于区分不同 CLI 参数预设")}
                onChange={(e) => setDraft({ ...draft, notes: e.target.value })}
              />
            </FormField>
            <FormField
              label="config.json"
              hint={t("切换启用时会合并到本机 ~/.gemini/config/config.json，不写入第三方网关")}
            >
              <JsonEditor
                value={draft.raw_config}
                height={260}
                ariaLabel="Antigravity preset config.json"
                onChange={handleDraftJsonChange}
              />
            </FormField>
          </div>
        )}
      </Modal>

      <ConfirmDialog
        open={deleting !== null}
        title={t("确定要删除这个配置方案吗？")}
        busy={busy}
        cancelLabel={t("取消")}
        confirmLabel={t("删除")}
        onCancel={() => setDeleting(null)}
        onConfirm={() => void confirmDelete()}
      >
        {deleting?.name}
      </ConfirmDialog>
    </div>
  );

  return <PageContent title="Antigravity" sections={[{ key: "agent-antigravity", estimatedHeight: 540, content }]} />;
}
