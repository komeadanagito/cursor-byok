import { useEffect, useState } from "react";
import cursorIconUrl from "../../shared/assets/icons/cursor.svg";
import {
  api,
  type AgentWindowMode,
  type AgentWindowSettingsView,
} from "../../shared/api";
import { Button } from "../../shared/ui/Button";
import { TextInput } from "../../shared/ui/FormControls";
import { Icon } from "../../shared/ui/Icon";
import { Select } from "../../shared/ui/Select";
import { TitledCard } from "../../shared/ui/TitledCard";
import { useMessage } from "../../shared/ui/message";
import styles from "./AgentWindowSettingsCard.module.scss";

async function copyToClipboard(text: string): Promise<void> {
  try {
    await api.copyCursorText(text);
  } catch {
    await navigator.clipboard.writeText(text);
  }
}

export function AgentWindowSettingsCard() {
  const message = useMessage();
  const [view, setView] = useState<AgentWindowSettingsView | null>(null);
  const [remotePortDraft, setRemotePortDraft] = useState("18080");
  const [customHost, setCustomHost] = useState("");
  const [savingMode, setSavingMode] = useState(false);
  const [savingPort, setSavingPort] = useState(false);
  const [busyHost, setBusyHost] = useState<string | null>(null);
  const [activeSnippet, setActiveSnippet] = useState<string | null>(null);

  useEffect(() => {
    void api.agentWindowSettings()
      .then((next) => {
        setView(next);
        setRemotePortDraft(String(next.ssh_remote_proxy_port));
      })
      .catch((cause: unknown) => {
        message(cause instanceof Error ? cause.message : String(cause));
      });
  }, [message]);

  const selectMode = async (mode: AgentWindowMode) => {
    if (!view || view.mode === mode) return;
    setSavingMode(true);
    try {
      const saved = await api.setAgentWindowSettings({
        mode,
        ssh_remote_proxy_port: view.ssh_remote_proxy_port,
      });
      setView(saved);
      message(
        mode === "glass"
          ? t("已切换为 Glass 兼容模式，重启 Grok Build 后生效")
          : t("已切换为 Molten 新版模式，重启 Grok Build 后生效"),
        { duration: 4_000 },
      );
    } catch (cause) {
      message(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setSavingMode(false);
    }
  };

  const saveRemotePort = async () => {
    if (!view) return;
    const parsed = Number(remotePortDraft);
    if (!Number.isInteger(parsed) || parsed < 1024 || parsed > 65_535) {
      message(t("远端映射端口必须是 1024–65535 之间的整数"));
      return;
    }
    setSavingPort(true);
    try {
      const saved = await api.setAgentWindowSettings({
        mode: view.mode,
        ssh_remote_proxy_port: parsed,
      });
      setView(saved);
      setRemotePortDraft(String(saved.ssh_remote_proxy_port));
      message(t("远端映射端口已保存；已适配的 SSH 主机请重新同步以更新远端环境变量"));
    } catch (cause) {
      message(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setSavingPort(false);
    }
  };

  const setupHost = async (host: string, localOnly = false) => {
    const trimmed = host.trim();
    if (!trimmed) return;
    setBusyHost(trimmed);
    try {
      const result = await api.setupAgentWindowSsh({ host: trimmed, local_only: localOnly });
      setView(result.settings);
      setCustomHost("");
      if (localOnly && result.manual_snippet) {
        setActiveSnippet(result.manual_snippet);
        await copyToClipboard(result.manual_snippet).catch(() => {});
        message(t("已写入本地 SSH 转发并复制远端配置命令，请在远端终端粘贴执行后重连 SSH"), { duration: 5_000 });
      } else {
        setActiveSnippet(null);
        message(t("SSH 主机 {host} 已完成 Molten 代理适配，在 Grok Build 中重连该主机即可生效", { host: trimmed }), { duration: 5_000 });
      }
    } catch (cause) {
      const error = cause instanceof Error ? cause.message : String(cause);
      message(error, { duration: 6_000 });
      if (view?.manual_setup_snippet) {
        setActiveSnippet(view.manual_setup_snippet);
      }
    } finally {
      setBusyHost(null);
    }
  };

  const removeHost = async (host: string) => {
    setBusyHost(host);
    try {
      const result = await api.removeAgentWindowSsh({ host });
      setView(result.settings);
      message(
        result.remote_applied
          ? t("已移除 SSH 主机 {host} 的本地转发与远端配置", { host })
          : t("已移除本地转发（远端主机未连接，跳过远端清理）"),
        { duration: 4_000 },
      );
    } catch (cause) {
      message(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusyHost(null);
    }
  };

  const copySnippet = async (snippet: string) => {
    try {
      await copyToClipboard(snippet);
      message(t("已复制手动配置命令"));
    } catch (cause) {
      message(cause instanceof Error ? cause.message : String(cause));
    }
  };

  const configuredLower = new Set((view?.configured_ssh_hosts ?? []).map((h) => h.toLowerCase()));
  const knownHosts = view?.known_ssh_hosts ?? [];
  const portDirty = view !== null && String(view.ssh_remote_proxy_port) !== remotePortDraft.trim();
  const readyForTunnel = Boolean(view?.ca_ready && view.local_proxy_port);

  return (
    <TitledCard
      title={<div className={styles.title}><Icon src={cursorIconUrl} size="1.1em" /><span>{t("Agent 窗口与 SSH 适配")}</span></div>}
    >
      <div className={styles.content}>
        <div className={styles.row}>
          <div className={styles.description}>
            <strong>{t("Agent 窗口模式")}</strong>
            <small>
              {view?.mode === "glass"
                ? t("Glass 兼容模式通过本地客户端中继 SSH 推理，无需配置远端主机；切换后需重启 Grok Build。")
                : t("Molten 新版模式支持 Canvas、内置浏览器与多主机并行；SSH 主机需通过下方反向隧道访问本地 BYOK 代理。")}
            </small>
          </div>
          <div className={styles.control}>
            <Select
              value={view?.mode ?? "molten"}
              disabled={!view || savingMode}
              ariaLabel={t("Agent 窗口模式")}
              options={[
                { value: "molten", label: t("Molten 新版（SSH 反向隧道）") },
                { value: "glass", label: t("Glass 兼容（SSH 免配置）") },
              ]}
              onChange={(mode) => void selectMode(mode as AgentWindowMode)}
            />
          </div>
        </div>

        {view?.mode === "molten" && (
          <div className={styles.moltenSection}>
            <div className={styles.portRow}>
              <div className={styles.description}>
                <strong>{t("SSH 远端映射端口")}</strong>
                <small>
                  {view.local_proxy_port
                    ? t("通过 SSH RemoteForward 将远端 127.0.0.1:{remote} 映射至本机代理 127.0.0.1:{local}。", {
                      remote: view.ssh_remote_proxy_port,
                      local: view.local_proxy_port,
                    })
                    : t("请先开启 Grok Build 接管以获取本地代理端口。")}
                </small>
              </div>
              <div className={styles.portControls}>
                <TextInput
                  type="number"
                  min={1024}
                  max={65535}
                  step={1}
                  value={remotePortDraft}
                  aria-label={t("SSH 远端映射端口")}
                  onChange={(event) => setRemotePortDraft(event.target.value)}
                />
                <Button
                  size="small"
                  variant={portDirty ? "primary" : undefined}
                  disabled={!portDirty || savingPort}
                  onClick={() => void saveRemotePort()}
                >
                  {savingPort ? t("保存中…") : t("保存")}
                </Button>
              </div>
            </div>

            {!readyForTunnel && (
              <small className={styles.warning}>
                {t("请先在 Grok Build 页面初始化并信任本地 CA、开启接管后再配置 SSH 主机。")}
              </small>
            )}

            <div className={styles.addRow}>
              <TextInput
                value={customHost}
                placeholder={t("输入 SSH 主机别名（如 prod-box）")}
                spellCheck={false}
                onChange={(event) => setCustomHost(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key === "Enter") {
                    event.preventDefault();
                    void setupHost(customHost, false);
                  }
                }}
              />
              <Button
                size="small"
                variant="primary"
                disabled={!readyForTunnel || !customHost.trim() || busyHost !== null}
                onClick={() => void setupHost(customHost, false)}
              >
                {busyHost === customHost.trim() && customHost.trim() ? t("配置中…") : t("一键配置")}
              </Button>
              <Button
                size="small"
                disabled={!readyForTunnel || !customHost.trim() || busyHost !== null}
                onClick={() => void setupHost(customHost, true)}
              >
                {t("写本地并复制命令")}
              </Button>
            </div>

            {knownHosts.length > 0 ? (
              <div className={styles.hostList}>
                {knownHosts.map((host) => {
                  const configured = configuredLower.has(host.toLowerCase());
                  const busy = busyHost === host;
                  return (
                    <div key={host} className={styles.hostRow}>
                      <div className={styles.hostIdentity}>
                        <span className={styles.hostName}>{host}</span>
                        <span className={styles.statusTag} data-configured={configured || undefined}>
                          {configured ? t("已适配") : t("未配置")}
                        </span>
                      </div>
                      <div className={styles.hostActions}>
                        <Button
                          size="small"
                          variant={configured ? undefined : "primary"}
                          disabled={!readyForTunnel || busyHost !== null}
                          onClick={() => void setupHost(host, false)}
                        >
                          {busy ? t("处理中…") : configured ? t("重新同步") : t("一键配置")}
                        </Button>
                        <Button
                          size="small"
                          disabled={!readyForTunnel || busyHost !== null}
                          onClick={() => void setupHost(host, true)}
                        >
                          {t("手动命令")}
                        </Button>
                        {configured && (
                          <Button
                            size="small"
                            disabled={busyHost !== null}
                            onClick={() => void removeHost(host)}
                          >
                            {t("移除")}
                          </Button>
                        )}
                      </div>
                    </div>
                  );
                })}
              </div>
            ) : (
              <small className={styles.hint}>
                {t("未在 ~/.ssh/config 中发现可用主机别名，可在上方手动输入别名进行适配。")}
              </small>
            )}

            <small className={styles.hint}>
              {t("一键配置会自动写入本地 ~/.ssh/config 的 RemoteForward、上传本地 CA 证书并在远端登录环境按需导出代理变量（需免密密钥登录；密码/2FA 主机请使用「手动命令」）。")}
            </small>

            {activeSnippet && (
              <div className={styles.snippetBox}>
                <div className={styles.snippetHeader}>
                  <strong>{t("手动配置命令")}</strong>
                  <div className={styles.snippetActions}>
                    <Button size="small" onClick={() => void copySnippet(activeSnippet)}>
                      {t("复制")}
                    </Button>
                    <Button size="small" onClick={() => setActiveSnippet(null)}>
                      {t("收起")}
                    </Button>
                  </div>
                </div>
                <pre className={styles.snippetPre}>{activeSnippet}</pre>
              </div>
            )}
          </div>
        )}
      </div>
    </TitledCard>
  );
}
