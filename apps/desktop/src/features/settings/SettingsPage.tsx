import { useEffect, useState } from "react";
import {
  api,
  type ProxySettings,
  type ProxySettingsInput,
  type TabSettings,
} from "../../shared/api";
import { PageContent } from "../../shell/layout/PageContent";
import { LegacyModelImport } from "../models/LegacyModelImport";
import { MigrationSettingsCard } from "./MigrationSettingsCard";
import { AppLifecycleSettingsCard } from "./AppLifecycleSettingsCard";
import { BrowserDevToolsCard } from "./BrowserDevToolsCard";
import { LocalRunSettingsCard } from "./LocalRunSettingsCard";
import { VisionSettingsCard } from "./VisionSettingsCard";
import { CommitSettingsCard } from "./CommitSettingsCard";
import { ExternalApiSettingsCard } from "./ExternalApiSettingsCard";
import { ProxySettingsCard } from "./ProxySettingsCard";
import { StorageSettingsCard } from "./StorageSettingsCard";
import { TabSettingsCard } from "./TabSettingsCard";
import { AgentWindowSettingsCard } from "./AgentWindowSettingsCard";
import { ModelPricesCard } from "../calls/ModelPricesCard";
import { Button } from "../../shared/ui/Button";
import { FormField, TextInput } from "../../shared/ui/FormControls";
import { Select } from "../../shared/ui/Select";
import { Switch } from "../../shared/ui/Switch";
import { TitledCard } from "../../shared/ui/TitledCard";
import { setLocalePreference, useI18n, type LocalePreference } from "../../i18n/store";
import { useMessage } from "../../shared/ui/message";
import { appStore, useAppStore } from "../../shared/store/appStore";
import { themeOptions } from "../../shared/theme/theme";
import styles from "./SettingsPage.module.scss";

export function SettingsPage() {
  const { calls, detailed, ports, theme } = useAppStore();
  const { preference, locale } = useI18n();
  const message = useMessage();
  const [proxyPort, setProxyPort] = useState(String(ports.proxy_port));
  const [servicePort, setServicePort] = useState(String(ports.service_port));
  const [editingPorts, setEditingPorts] = useState(false);
  const [savingPorts, setSavingPorts] = useState(false);
  const [minimalMode, setMinimalMode] = useState(false);
  const [cacheWarmup, setCacheWarmup] = useState(false);
  const [outboundProxy, setOutboundProxy] = useState<ProxySettings | null>(null);
  const [proxyDraft, setProxyDraft] = useState<ProxySettingsInput>({ mode: "default", address: "", auth_enabled: false, username: "", password: "" });
  const [editingProxy, setEditingProxy] = useState(false);
  const [savingProxy, setSavingProxy] = useState(false);
  const [tabSettings, setTabSettings] = useState<TabSettings | null>(null);
  const [tabDraft, setTabDraft] = useState<TabSettings>({ mode: "public", address: "" });
  const [editingTab, setEditingTab] = useState(false);
  const [savingTab, setSavingTab] = useState(false);

  useEffect(() => {
    const report = (cause: unknown) => message(cause instanceof Error ? cause.message : String(cause));
    void api.minimalModeSettings().then((next) => setMinimalMode(next.enabled)).catch(report);
    void api.cacheWarmupSettings().then((next) => setCacheWarmup(next.enabled)).catch(report);
    void api.proxySettings().then((next) => {
      setOutboundProxy(next);
      setProxyDraft({ mode: next.mode, address: next.address, auth_enabled: next.auth_enabled, username: next.username, password: "" });
    }).catch(report);
    void api.tabSettings().then((next) => {
      setTabSettings(next);
      setTabDraft(next);
    }).catch(report);
  }, [message]);

  useEffect(() => {
    setProxyPort(String(ports.proxy_port));
    setServicePort(String(ports.service_port));
  }, [ports.proxy_port, ports.service_port]);

  const parsePort = (value: string, label: string) => {
    const port = Number(value);
    if (!Number.isInteger(port) || port < 0 || port > 65_535) {
      throw new Error(`${label}${t("必须是 0–65535 之间的整数")}`);
    }
    return port;
  };

  const savePorts = async () => {
    try {
      const next = {
        ...ports,
        proxy_port: parsePort(proxyPort, t("代理端口")),
        service_port: parsePort(servicePort, t("服务端口")),
      };
      setSavingPorts(true);
      if (await appStore.updatePorts(next)) {
        setEditingPorts(false);
        message(t("端口设置已保存，重启软件后生效"), { duration: 4_000 });
      }
    } catch (cause) {
      message(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setSavingPorts(false);
    }
  };

  const editPorts = () => {
    setProxyPort(String(ports.proxy_port));
    setServicePort(String(ports.service_port));
    setEditingPorts(true);
  };

  const cancelPortEdit = () => {
    setProxyPort(String(ports.proxy_port));
    setServicePort(String(ports.service_port));
    setEditingPorts(false);
  };

  const toggleMinimalMode = async (enabled: boolean) => {
    setMinimalMode(enabled);
    try {
      const saved = await api.setMinimalModeSettings({ enabled });
      setMinimalMode(saved.enabled);
    } catch (cause) {
      setMinimalMode(!enabled);
      message(cause instanceof Error ? cause.message : String(cause));
    }
  };

  const toggleCacheWarmup = async (enabled: boolean) => {
    setCacheWarmup(enabled);
    try {
      const saved = await api.setCacheWarmupSettings({ enabled });
      setCacheWarmup(saved.enabled);
    } catch (cause) {
      setCacheWarmup(!enabled);
      message(cause instanceof Error ? cause.message : String(cause));
    }
  };

  const editProxy = () => {
    if (!outboundProxy) return;
    setProxyDraft({ mode: outboundProxy.mode, address: outboundProxy.address, auth_enabled: outboundProxy.auth_enabled, username: outboundProxy.username, password: "" });
    setEditingProxy(true);
  };

  const cancelProxyEdit = () => {
    if (outboundProxy) {
      setProxyDraft({ mode: outboundProxy.mode, address: outboundProxy.address, auth_enabled: outboundProxy.auth_enabled, username: outboundProxy.username, password: "" });
    }
    setEditingProxy(false);
  };

  const saveProxy = async () => {
    try {
      setSavingProxy(true);
      const saved = await api.setProxySettings({ ...proxyDraft, password: proxyDraft.password || undefined });
      setOutboundProxy(saved);
      setProxyDraft({ mode: saved.mode, address: saved.address, auth_enabled: saved.auth_enabled, username: saved.username, password: "" });
      setEditingProxy(false);
      message(t("代理设置已保存"));
    } catch (cause) {
      message(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setSavingProxy(false);
    }
  };

  const editTab = () => {
    if (!tabSettings) return;
    setTabDraft(tabSettings);
    setEditingTab(true);
  };

  const cancelTabEdit = () => {
    if (tabSettings) setTabDraft(tabSettings);
    setEditingTab(false);
  };

  const saveTab = async () => {
    try {
      if (tabDraft.mode === "custom" && !tabDraft.address.trim()) throw new Error(t("TAB 服务地址不能为空"));
      setSavingTab(true);
      const saved = await api.setTabSettings({ ...tabDraft, address: tabDraft.address.trim() });
      setTabSettings(saved);
      setTabDraft(saved);
      setEditingTab(false);
      message(t("TAB 设置已保存"));
    } catch (cause) {
      message(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setSavingTab(false);
    }
  };

  const content = (
    <div className={styles.page}>
      <TitledCard title={t("调用观测")}>
        <div className={styles.settingRow}>
          <div className={styles.settingCopy}>
            <strong>{t("详细模式")}</strong>
            <small>
              {t("额外保存完整请求和流响应；默认只保存时间、状态与用量。")}
            </small>
          </div>
          <Switch
            label={t("详细模式")}
            checked={detailed}
            onChange={(checked) => void appStore.updateDetailed(checked)}
          />
        </div>
        <div className={styles.settingRow}>
          <div className={styles.settingCopy}>
            <strong>{t("极简模式")}</strong>
            <small>
              {t("收拢为单 Shell、代码搜索与浏览器工具，减少提示词体积并提升强模型稳定性。")}
            </small>
          </div>
          <Switch
            label={t("极简模式")}
            checked={minimalMode}
            onChange={(checked) => void toggleMinimalMode(checked)}
          />
        </div>
        <div className={styles.settingRow}>
          <div className={styles.settingCopy}>
            <strong>{t("空闲缓存预热")}</strong>
            <small>
              {t("长对话空闲 15 分钟后自动重放 1 次保活前缀缓存，可能产生少量额外费用，默认关闭。")}
            </small>
          </div>
          <Switch
            label={t("空闲缓存预热")}
            checked={cacheWarmup}
            onChange={(checked) => void toggleCacheWarmup(checked)}
          />
        </div>
      </TitledCard>

      <TitledCard title={t("端口设置")} action={editingPorts ? (
        <div className={styles.cardActions}>
          <Button size="small" disabled={savingPorts} onClick={cancelPortEdit}>{t("取消")}</Button>
          <Button variant="primary" size="small" disabled={savingPorts} onClick={() => void savePorts()}>{savingPorts ? t("保存中…") : t("保存")}</Button>
        </div>
      ) : (
        <Button size="small" onClick={editPorts}>{t("编辑")}</Button>
      )}>
        <div className={styles.portSettings}>
          <div className={styles.portFields}>
            {editingPorts ? <><FormField
              label={t("代理端口")}
              hint={t("Grok Build 使用的本地代理端口；填写 0 时启动时随机选择。")}
            >
              <TextInput
                type="number"
                min={0}
                max={65535}
                step={1}
                value={proxyPort}
                onChange={(event) => setProxyPort(event.target.value)}
              />
            </FormField>
            <FormField
              label={t("服务端口")}
              hint={t(
                "桌面前端连接的本地管理服务端口；填写 0 时启动时随机选择。",
              )}
            >
              <TextInput
                type="number"
                min={0}
                max={65535}
                step={1}
                value={servicePort}
                onChange={(event) => setServicePort(event.target.value)}
              />
            </FormField></> : <>
              <div className={styles.portValue}><strong>{t("代理端口")}</strong><span>{ports.proxy_port}</span></div>
              <div className={styles.portValue}><strong>{t("服务端口")}</strong><span>{ports.service_port}</span></div>
            </>}
          </div>
          <div className={styles.portFooter}>
            <small>
              {t(
                "端口被占用时会自动选择新的随机端口并保存。修改后需要重启软件才会生效。",
              )}
            </small>
          </div>
        </div>
      </TitledCard>

      <ExternalApiSettingsCard />
      <ProxySettingsCard settings={outboundProxy} draft={proxyDraft} editing={editingProxy} saving={savingProxy} onDraftChange={setProxyDraft} onEdit={editProxy} onCancel={cancelProxyEdit} onSave={() => void saveProxy()} />
      <TabSettingsCard settings={tabSettings} draft={tabDraft} editing={editingTab} saving={savingTab} onDraftChange={setTabDraft} onEdit={editTab} onCancel={cancelTabEdit} onSave={() => void saveTab()} />
      <AgentWindowSettingsCard />
      <VisionSettingsCard />
      <BrowserDevToolsCard />
      <LocalRunSettingsCard />
      <CommitSettingsCard />
      <AppLifecycleSettingsCard />
      <MigrationSettingsCard />

      <LegacyModelImport>{({ busy, previewing, open }) => <TitledCard title={t("导入")}>
        <div className={styles.importRow}>
          <div className={styles.settingCopy}>
            <strong>{t("旧版配置")}</strong>
            <small>{t("从本机旧版配置读取模型；确认前会显示新增和已存在的模型。")}</small>
          </div>
          <Button size="small" disabled={busy} onClick={open}>
            {previewing ? t("读取中…") : t("查看并导入")}
          </Button>
        </div>
      </TitledCard>}</LegacyModelImport>

      <TitledCard title={t("外观与语言")}>
        <div className={styles.settingRow}>
          <div className={styles.settingCopy}>
            <strong>{t("主题模式")}</strong>
            <small>{t("支持安静中性亮色与纯碳黑暗色界面。")}</small>
          </div>
          <div className={styles.themeSegment} role="group" aria-label={t("主题模式")}>
            {themeOptions.map(({ id }) => (
              <button
                type="button"
                aria-pressed={theme === id}
                className={theme === id ? styles.selected : ""}
                key={id}
                onClick={(event) => appStore.selectTheme(id, { x: event.clientX, y: event.clientY })}
              >
                {id === "default-dark" ? t("暗色") : t("亮色")}
              </button>
            ))}
          </div>
        </div>
        <div className={styles.settingRow}>
          <div className={styles.settingCopy}>
            <strong>{t("界面语言")}</strong>
            <small>{t("默认跟随操作系统；不支持的系统语言使用英文。当前：{language}", { language: locale === "zh-CN" ? "简体中文" : locale === "pt-BR" ? "Português (Brasil)" : "English" })}</small>
          </div>
          <div className={styles.languageControl}>
            <Select
              value={preference}
              ariaLabel={t("界面语言")}
              options={[
                { value: "system", label: t("跟随系统") },
                { value: "zh-CN", label: "简体中文" },
                { value: "en-US", label: "English" },
                { value: "pt-BR", label: "Português (Brasil)" },
              ]}
              onChange={(value) => setLocalePreference(value as LocalePreference)}
            />
          </div>
        </div>
      </TitledCard>

      <ModelPricesCard calls={calls} />
      <StorageSettingsCard />
    </div>
  );
  return <PageContent title={t("设置")} sections={[{ key: "settings", estimatedHeight: 1400, content }]} />;
}
