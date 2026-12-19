//! Local Antigravity CLI (`agy acp`) hook and modal selector for choosing enabled models.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, type AcpCatalog, type AcpCustomize } from "../../shared/api";
import { appStore } from "../../shared/store/appStore";
import { Button } from "../../shared/ui/Button";
import { Checkbox } from "../../shared/ui/Checkbox";
import controls from "../../shared/ui/Controls.module.scss";
import { FormField, TextInput } from "../../shared/ui/FormControls";
import { Icon } from "../../shared/ui/Icon";
import { editIcon } from "../../shared/ui/icons";
import { Modal } from "../../shared/ui/Modal";
import { useMessage } from "../../shared/ui/message";

type AcpModel = AcpCatalog["models"][number];

const errorText = (cause: unknown) => cause instanceof Error ? cause.message : String(cause);

export const enabledAcpModels = (catalog: AcpCatalog) => catalog.models.filter((model) => !catalog.disabled.includes(model.id));
export const acpGroupName = (catalog: AcpCatalog | null | undefined) => catalog?.group_name?.trim() || "Antigravity";
const acpModelName = (catalog: AcpCatalog, model: AcpModel) => catalog.aliases?.[model.id] || model.name || model.id;

export const acpSummary = (catalog: AcpCatalog) =>
  `${catalog.binary_path || "agy"} acp · ${t("已启用 {enabled} / {total} 个模型", { enabled: enabledAcpModels(catalog).length, total: catalog.models.length })}`;

/** Antigravity ACP catalog: undefined while loading, null when not connected. */
export function useAcpCatalog() {
  const [catalog, setCatalog] = useState<AcpCatalog | null | undefined>(undefined);
  const message = useMessage();
  const reload = useCallback(() => api.acp().then(setCatalog, (cause: unknown) => {
    message(errorText(cause));
    setCatalog(null);
  }), [message]);
  useEffect(() => { void reload(); }, [reload]);
  return { catalog, setCatalog, reload };
}

export function AcpModelsModal({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { catalog, setCatalog, reload } = useAcpCatalog();
  const [query, setQuery] = useState("");
  const [binaryDraft, setBinaryDraft] = useState("");
  const [busy, setBusy] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [customizing, setCustomizing] = useState<AcpModel | null>(null);
  const saving = useRef(Promise.resolve());
  const message = useMessage();

  useEffect(() => {
    if (open) void reload();
  }, [open, reload]);

  useEffect(() => {
    if (catalog) setBinaryDraft(catalog.binary_path ?? "");
  }, [catalog]);

  const run = async (action: () => Promise<void>) => {
    setBusy(true);
    try { await action(); } catch (cause) { message(errorText(cause)); } finally { setBusy(false); }
  };
  const connect = (path?: string) => run(async () => {
    await api.connectAcp(path?.trim() || undefined);
    setCatalog(await api.acp());
    await appStore.refresh();
  });
  const disconnect = () => run(async () => {
    await api.disconnectAcp();
    setCatalog(null);
    await appStore.refresh();
  });

  const select = (ids: string[], on: boolean) => {
    if (!catalog) return;
    const enabled = new Set(enabledAcpModels(catalog).map((model) => model.id));
    for (const id of ids) {
      if (on) enabled.add(id);
      else enabled.delete(id);
    }
    setCatalog({ ...catalog, disabled: catalog.models.map((model) => model.id).filter((id) => !enabled.has(id)) });
    saving.current = saving.current.then(async () => {
      try {
        await api.selectAcpModels([...enabled]);
        await appStore.refresh();
      } catch (cause) {
        message(errorText(cause));
        setCatalog(await api.acp());
      }
    });
  };

  const customize = async (input: AcpCustomize) => {
    const next = await api.customizeAcp(input);
    setCatalog(next);
    await appStore.refresh();
  };

  const filtered = useMemo(() => {
    const needle = query.trim().toLowerCase();
    return (catalog?.models ?? []).filter((model) => {
      if (!needle) return true;
      const name = catalog ? acpModelName(catalog, model) : model.id;
      return `${model.id} ${name}`.toLowerCase().includes(needle);
    });
  }, [catalog, query]);

  return <>
    <Modal
      fullHeight
      open={open}
      title={catalog ? acpGroupName(catalog) : "Antigravity (ACP)"}
      busy={busy}
      onClose={onClose}
      onSubmit={onClose}
      submitLabel={t("完成")}
    >
      {catalog === undefined
        ? <div style={{ padding: 12 }}>{t("正在读取 Antigravity ACP 状态…")}</div>
        : catalog === null
          ? <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
            <span>{t("通过本机官方 agy acp 子进程调用模型，无需 OAuth 插件。请先在终端完成 agy 登录。")}</span>
            <FormField label={t("agy 可执行文件路径")} hint={t("留空则自动从 PATH 和常见安装目录查找")}>
              <TextInput value={binaryDraft} placeholder="agy" onChange={(event) => setBinaryDraft(event.target.value)} />
            </FormField>
            <div>
              <Button variant="primary" disabled={busy} onClick={() => void connect(binaryDraft)}>
                {busy ? t("连接中…") : t("连接 Antigravity")}
              </Button>
            </div>
          </div>
          : <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
            <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
              <div style={{ flex: "1 1 220px" }}>
                <TextInput
                  value={query}
                  placeholder={t("搜索模型名称或 ID")}
                  aria-label={t("搜索模型名称或 ID")}
                  onChange={(event) => setQuery(event.target.value)}
                />
              </div>
              <Button size="small" disabled={busy} onClick={() => void connect(catalog.binary_path ?? undefined)}>{t("同步目录")}</Button>
              <Button size="small" disabled={busy} onClick={() => setSettingsOpen(true)}>{t("设置")}</Button>
              <Button size="small" disabled={busy} onClick={() => void disconnect()}>{t("断开连接")}</Button>
            </div>
            <div style={{ fontSize: 12, color: "var(--vscode-descriptionForeground)" }}>{acpSummary(catalog)}</div>
            {filtered.length === 0
              ? <div style={{ padding: 12, color: "var(--vscode-descriptionForeground)" }}>{t("没有匹配的模型")}</div>
              : <div style={{ display: "flex", flexDirection: "column", gap: 6, paddingTop: 8, borderTop: "1px solid var(--vscode-sideBar-border)" }}>
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                  <strong>{acpGroupName(catalog)} ({filtered.filter((m) => !catalog.disabled.includes(m.id)).length}/{filtered.length})</strong>
                  <Button
                    size="small"
                    onClick={() => {
                      const ids = filtered.map((m) => m.id);
                      const all = ids.every((id) => !catalog.disabled.includes(id));
                      select(ids, !all);
                    }}
                  >
                    {filtered.every((m) => !catalog.disabled.includes(m.id)) ? t("全不选") : t("全选")}
                  </Button>
                </div>
                {filtered.map((model) => {
                  const on = !catalog.disabled.includes(model.id);
                  const name = acpModelName(catalog, model);
                  return <div key={model.id} style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                    <Checkbox
                      checked={on}
                      label={`${name} (${model.id})`}
                      onChange={(checked) => select([model.id], checked)}
                    />
                    <button
                      type="button"
                      className={controls.iconButton}
                      aria-label={t("编辑 {model}", { model: name })}
                      onClick={() => setCustomizing(model)}
                    >
                      <Icon icon={editIcon} size="1em" />
                    </button>
                  </div>;
                })}
              </div>}
          </div>}
    </Modal>
    {catalog && (
      <AcpSettingsModal
        open={settingsOpen}
        catalog={catalog}
        busy={busy}
        onClose={() => setSettingsOpen(false)}
        onSubmit={async (groupName, binaryPath) => {
          await run(async () => {
            await customize({ group_name: groupName, binary_path: binaryPath });
            setSettingsOpen(false);
          });
        }}
      />
    )}
    {catalog && customizing && (
      <AcpModelAliasModal
        catalog={catalog}
        model={customizing}
        busy={busy}
        onClose={() => setCustomizing(null)}
        onSubmit={async (alias) => {
          await run(async () => {
            await customize({ aliases: { [customizing.id]: alias } });
            setCustomizing(null);
          });
        }}
      />
    )}
  </>;
}

function AcpSettingsModal({ open, catalog, busy, onClose, onSubmit }: {
  open: boolean;
  catalog: AcpCatalog;
  busy: boolean;
  onClose: () => void;
  onSubmit: (groupName: string, binaryPath: string) => void;
}) {
  const [name, setName] = useState(acpGroupName(catalog));
  const [binaryPath, setBinaryPath] = useState(catalog.binary_path ?? "");
  useEffect(() => {
    if (open) {
      setName(acpGroupName(catalog));
      setBinaryPath(catalog.binary_path ?? "");
    }
  }, [open, catalog]);
  return <Modal open={open} title={t("渠道设置")} busy={busy} onClose={onClose} onSubmit={() => onSubmit(name, binaryPath.trim())}>
    <FormField label={t("渠道名称")} hint={t("留空或填 Antigravity 恢复默认")}>
      <TextInput value={name} placeholder="Antigravity" onChange={(event) => setName(event.target.value)} />
    </FormField>
    <FormField label={t("agy 可执行文件路径")} hint={t("留空则自动从 PATH 和常见安装目录查找")}>
      <TextInput value={binaryPath} placeholder="agy" onChange={(event) => setBinaryPath(event.target.value)} />
    </FormField>
  </Modal>;
}

function AcpModelAliasModal({ catalog, model, busy, onClose, onSubmit }: {
  catalog: AcpCatalog;
  model: AcpModel;
  busy: boolean;
  onClose: () => void;
  onSubmit: (alias: string) => void;
}) {
  const [alias, setAlias] = useState(catalog.aliases?.[model.id] ?? "");
  const originalName = model.name || model.id;
  return <Modal
    open
    title={t("编辑 {model}", { model: originalName })}
    busy={busy}
    onClose={onClose}
    onSubmit={() => onSubmit(alias.trim())}
  >
    <FormField label={t("显示名称")} hint={t("留空恢复默认名称")}>
      <TextInput value={alias} placeholder={originalName} onChange={(event) => setAlias(event.target.value)} />
    </FormField>
  </Modal>;
}
