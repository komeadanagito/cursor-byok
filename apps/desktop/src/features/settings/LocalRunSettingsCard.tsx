//! Configures SSH hosts that auto-allow local_run commands without per-conversation approval.
import { useEffect, useState } from "react";
import { api, type LocalRunSettingsView } from "../../shared/api";
import { Button } from "../../shared/ui/Button";
import { Checkbox } from "../../shared/ui/Checkbox";
import { TextInput } from "../../shared/ui/FormControls";
import { TitledCard } from "../../shared/ui/TitledCard";
import { useMessage } from "../../shared/ui/message";
import styles from "./LocalRunSettingsCard.module.scss";

export function LocalRunSettingsCard() {
  const message = useMessage();
  const [view, setView] = useState<LocalRunSettingsView | null>(null);
  const [draftHost, setDraftHost] = useState("");
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    void api.localRunSettings().then(setView).catch((cause: unknown) => {
      message(cause instanceof Error ? cause.message : String(cause));
    });
  }, [message]);

  const saveHosts = async (nextHosts: string[]) => {
    setSaving(true);
    try {
      const saved = await api.setLocalRunSettings({ auto_allow_ssh_hosts: nextHosts });
      setView(saved);
    } catch (cause) {
      message(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setSaving(false);
    }
  };

  const toggleHost = (host: string, checked: boolean) => {
    const current = view?.auto_allow_ssh_hosts ?? [];
    const next = checked
      ? [...current, host]
      : current.filter((item) => item.toLowerCase() !== host.toLowerCase());
    void saveHosts(next);
  };

  const addCustomHost = () => {
    const trimmed = draftHost.trim();
    if (!trimmed) return;
    setDraftHost("");
    toggleHost(trimmed, true);
  };

  const knownHosts = view?.known_ssh_hosts ?? [];
  const allowedLower = new Set((view?.auto_allow_ssh_hosts ?? []).map((h) => h.toLowerCase()));

  return (
    <TitledCard title={t("本机命令自动放行")}>
      <div className={styles.body}>
        <small className={styles.hint}>
          {t("SSH 远端工作区中的对话触发 local_run 时，已勾选的主机可直接执行而无需逐次确认。")}
        </small>
        <div className={styles.addRow}>
          <TextInput
            value={draftHost}
            placeholder={t("输入 SSH 主机别名（如 prod-box）")}
            spellCheck={false}
            onChange={(e) => setDraftHost(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                addCustomHost();
              }
            }}
          />
          <Button size="small" disabled={saving || !draftHost.trim()} onClick={addCustomHost}>
            {t("添加")}
          </Button>
        </div>
        {knownHosts.length > 0 ? (
          <div className={styles.hostList}>
            {knownHosts.map((host) => (
              <div key={host} className={styles.hostRow}>
                <Checkbox
                  label={host}
                  checked={allowedLower.has(host.toLowerCase())}
                  disabled={saving}
                  onChange={(checked) => toggleHost(host, checked)}
                />
              </div>
            ))}
          </div>
        ) : (
          <small className={styles.empty}>{t("未在 ~/.ssh/config 中发现可用主机别名，可手动添加。")}</small>
        )}
      </div>
    </TitledCard>
  );
}
