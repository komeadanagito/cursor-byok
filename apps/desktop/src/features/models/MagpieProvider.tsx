//! Local Magpie gateway hook and classic modal selector for choosing enabled models.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, type MagpieCatalog, type MagpieCustomize, type MagpieProtocol } from "../../shared/api";
import { appStore } from "../../shared/store/appStore";
import { Button } from "../../shared/ui/Button";
import { Checkbox } from "../../shared/ui/Checkbox";
import controls from "../../shared/ui/Controls.module.scss";
import { FormField, TextInput } from "../../shared/ui/FormControls";
import { Icon } from "../../shared/ui/Icon";
import { editIcon } from "../../shared/ui/icons";
import { Modal } from "../../shared/ui/Modal";
import { Select } from "../../shared/ui/Select";
import { useMessage } from "../../shared/ui/message";

type GatewayModel = MagpieCatalog["models"][number];

const errorText = (cause: unknown) => cause instanceof Error ? cause.message : String(cause);
const vendor = (id: string) => id.includes("/") ? id.slice(0, id.indexOf("/")) : "";

export const enabledMagpieModels = (catalog: MagpieCatalog) => catalog.models.filter((model) => !catalog.disabled.includes(model.id));
export const magpieGroupName = (catalog: MagpieCatalog | null | undefined) => catalog?.group_name?.trim() || "Magpie";
const magpieModelName = (catalog: MagpieCatalog, model: GatewayModel) => catalog.aliases?.[model.id] || model.magpie_label || model.display_name || model.id;

const protocolOptions = () => [
  { value: "", label: t("跟随网关") },
  { value: "anthropic", label: "Anthropic /v1/messages" },
  { value: "openai_responses", label: "OpenAI /v1/responses" },
  { value: "openai_chat", label: "OpenAI /v1/chat/completions" },
];

export const magpieSummary = (catalog: MagpieCatalog) =>
  `127.0.0.1:${catalog.port} · ${t("已启用 {enabled} / {total} 个模型", { enabled: enabledMagpieModels(catalog).length, total: catalog.models.length })}`;

/** Magpie's catalog: undefined while loading, null when the gateway is not connected. */
export function useMagpieCatalog() {
  const [catalog, setCatalog] = useState<MagpieCatalog | null | undefined>(undefined);
  const message = useMessage();
  const reload = useCallback(() => api.magpie().then(setCatalog, (cause: unknown) => {
    message(errorText(cause));
    setCatalog(null);
  }), [message]);
  useEffect(() => { void reload(); }, [reload]);
  return { catalog, setCatalog, reload };
}

export function MagpieModelsModal({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { catalog, setCatalog, reload } = useMagpieCatalog();
  const [query, setQuery] = useState("");
  const [busy, setBusy] = useState(false);
  const [renaming, setRenaming] = useState(false);
  const [customizing, setCustomizing] = useState<GatewayModel | null>(null);
  const saving = useRef(Promise.resolve());
  const message = useMessage();

  useEffect(() => {
    if (open) void reload();
  }, [open, reload]);

  const run = async (action: () => Promise<void>) => {
    setBusy(true);
    try { await action(); } catch (cause) { message(errorText(cause)); } finally { setBusy(false); }
  };
  const connect = () => run(async () => {
    await api.connectMagpie();
    setCatalog(await api.magpie());
    await appStore.refresh();
  });
  const disconnect = () => run(async () => {
    await api.disconnectMagpie();
    setCatalog(null);
    await appStore.refresh();
  });

  const select = (ids: string[], on: boolean) => {
    if (!catalog) return;
    const enabled = new Set(enabledMagpieModels(catalog).map((model) => model.id));
    for (const id of ids) {
      if (on) enabled.add(id);
      else enabled.delete(id);
    }
    setCatalog({ ...catalog, disabled: catalog.models.map((model) => model.id).filter((id) => !enabled.has(id)) });
    saving.current = saving.current.then(async () => {
      try {
        await api.selectMagpieModels([...enabled]);
        await appStore.refresh();
      } catch (cause) {
        message(errorText(cause));
        setCatalog(await api.magpie());
      }
    });
  };

  // Names and protocols change how Cursor registers the models, so the model list reloads after each save.
  const customize = async (input: MagpieCustomize) => {
    const next = await api.customizeMagpie(input);
    setCatalog(next);
    await appStore.refresh();
  };

  const groups = useMemo(() => {
    const needle = query.trim().toLowerCase();
    const result = new Map<string, GatewayModel[]>();
    for (const model of catalog?.models ?? []) {
      const name = catalog ? magpieModelName(catalog, model) : model.id;
      if (needle && !`${model.id} ${name}`.toLowerCase().includes(needle)) continue;
      const key = vendor(model.id) || t("其他");
      result.set(key, [...(result.get(key) ?? []), model]);
    }
    return [...result.entries()];
  }, [catalog, query]);

  return <>
    <Modal
      fullHeight
      open={open}
      title={catalog ? magpieGroupName(catalog) : t("Magpie 本地网关")}
      busy={busy}
      onClose={onClose}
      onSubmit={onClose}
      submitLabel={t("完成")}
    >
      {catalog === undefined
        ? <div style={{ padding: 12 }}>{t("正在读取 Magpie 状态…")}</div>
        : catalog === null
          ? <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
            <span>{t("先在这台电脑上启动 Magpie，BYOK 会自动找到它并同步可用的对话模型。")}</span>
            <div>
              <Button variant="primary" disabled={busy} onClick={() => void connect()}>
                {busy ? t("处理中…") : t("连接 Magpie")}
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
              <Button size="small" disabled={busy} onClick={() => void connect()}>{t("同步目录")}</Button>
              <Button size="small" disabled={busy} onClick={() => setRenaming(true)}>{t("设置")}</Button>
              <Button size="small" disabled={busy} onClick={() => void disconnect()}>{t("断开连接")}</Button>
            </div>
            <div style={{ fontSize: 12, color: "var(--vscode-descriptionForeground)" }}>{magpieSummary(catalog)}</div>
            {groups.length === 0
              ? <div style={{ padding: 12, color: "var(--vscode-descriptionForeground)" }}>{t("没有匹配的模型")}</div>
              : groups.map(([groupName, groupModels]) => {
                const ids = groupModels.map((model) => model.id);
                const enabledCount = ids.filter((id) => !catalog.disabled.includes(id)).length;
                const all = enabledCount === ids.length;
                return <div key={groupName} style={{ display: "flex", flexDirection: "column", gap: 6, paddingTop: 8, borderTop: "1px solid var(--vscode-sideBar-border)" }}>
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                    <strong>{groupName} ({enabledCount}/{ids.length})</strong>
                    <Button size="small" onClick={() => select(ids, !all)}>{all ? t("全不选") : t("全选")}</Button>
                  </div>
                  {groupModels.map((model) => {
                    const on = !catalog.disabled.includes(model.id);
                    const name = magpieModelName(catalog, model);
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
                </div>;
              })}
          </div>}
    </Modal>
    {catalog && (
      <RenameGroupModal
        open={renaming}
        catalog={catalog}
        busy={busy}
        onClose={() => setRenaming(false)}
        onSubmit={async (name, imageModel) => {
          await run(async () => {
            await customize({ group_name: name, image_model: imageModel });
            setRenaming(false);
          });
        }}
      />
    )}
    {catalog && customizing && (
      <CustomizeModelModal
        catalog={catalog}
        model={customizing}
        busy={busy}
        onClose={() => setCustomizing(null)}
        onSubmit={async (alias, protocol) => {
          await run(async () => {
            await customize({ aliases: { [customizing.id]: alias }, protocols: { [customizing.id]: protocol } });
            setCustomizing(null);
          });
        }}
      />
    )}
  </>;
}

function RenameGroupModal({ open, catalog, busy, onClose, onSubmit }: {
  open: boolean;
  catalog: MagpieCatalog;
  busy: boolean;
  onClose: () => void;
  onSubmit: (name: string, imageModel: string) => void;
}) {
  const [name, setName] = useState(magpieGroupName(catalog));
  const [imageModel, setImageModel] = useState(catalog.image_model ?? "");
  useEffect(() => {
    if (open) {
      setName(magpieGroupName(catalog));
      setImageModel(catalog.image_model ?? "");
    }
  }, [open, catalog]);
  return <Modal open={open} title={t("渠道设置")} busy={busy} onClose={onClose} onSubmit={() => onSubmit(name, imageModel.trim())}>
    <FormField label={t("渠道名称")} hint={t("这个渠道下的模型在 Grok Build 里都归到这个组名下；清空或填 Magpie 恢复默认")}>
      <TextInput value={name} placeholder="Magpie" onChange={(event) => setName(event.target.value)} />
    </FormField>
    <FormField label={t("默认生图模型")} hint={t("Grok Build 的 GenerateImage 工具用它出图；清空关闭生图")}>
      <TextInput value={imageModel} placeholder="gpt-image-1.5" onChange={(event) => setImageModel(event.target.value)} />
    </FormField>
  </Modal>;
}

function CustomizeModelModal({ catalog, model, busy, onClose, onSubmit }: {
  catalog: MagpieCatalog;
  model: GatewayModel;
  busy: boolean;
  onClose: () => void;
  onSubmit: (alias: string, protocol: MagpieProtocol | null) => void;
}) {
  const [alias, setAlias] = useState(catalog.aliases?.[model.id] ?? "");
  const [protocol, setProtocol] = useState<string>(catalog.protocols?.[model.id] ?? "");
  const originalName = model.magpie_label || model.display_name || model.id;
  const native = (model.native_endpoints ?? []).join(" ");
  return <Modal
    open
    title={t("编辑 {model}", { model: originalName })}
    busy={busy}
    onClose={onClose}
    onSubmit={() => onSubmit(alias.trim(), (protocol || null) as MagpieProtocol | null)}
  >
    <FormField label={t("显示名称")} hint={t("留空恢复网关原本的名称")}>
      <TextInput value={alias} placeholder={originalName} onChange={(event) => setAlias(event.target.value)} />
    </FormField>
    <FormField label={t("访问协议")} hint={native ? t("网关原生支持：{endpoints}", { endpoints: native }) : t("网关会为不在原生协议里的请求做转换")}>
      <Select value={protocol} options={protocolOptions()} ariaLabel={t("访问协议")} onChange={setProtocol} />
    </FormField>
  </Modal>;
}
