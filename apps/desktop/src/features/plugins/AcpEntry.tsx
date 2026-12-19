//! Built-in Antigravity (ACP) entry in the plugin list.
import { useEffect, useState } from "react";
import { useKeepAliveContext } from "keepalive-for-react";
import { useNavigate } from "react-router-dom";
import { api, type AcpCatalog } from "../../shared/api";
import antigravityLogo from "../../shared/assets/provider-icons/antigravity.svg";
import { Button } from "../../shared/ui/Button";
import { Card } from "../../shared/ui/Card";
import { Icon } from "../../shared/ui/Icon";
import styles from "./PluginManagementPage.module.scss";

export function AcpEntry() {
  const navigate = useNavigate();
  const [catalog, setCatalog] = useState<AcpCatalog | null | undefined>(undefined);
  const { active } = useKeepAliveContext();

  useEffect(() => {
    if (!active) return;
    let cancelled = false;
    void api.acp().then(value => {
      if (!cancelled) setCatalog(value);
    }, () => {
      if (!cancelled) setCatalog(null);
    });
    return () => { cancelled = true; };
  }, [active]);

  const enabled = catalog?.models.filter(model => !catalog.disabled.includes(model.id)).length ?? 0;
  const stateBadge = catalog === undefined
    ? <span className={styles.stateBadge}>{t("读取中…")}</span>
    : catalog === null
      ? <span className={styles.stateBadge}>{t("未连接")}</span>
      : <span className={`${styles.stateBadge} ${styles.stateReady}`}>{t("已连接")}</span>;
  const note = catalog === undefined
    ? ""
    : catalog === null
      ? t("使用本机官方 agy acp 通道调用模型")
      : t("已启用 {enabled} / {total} 个模型", { enabled, total: catalog.models.length });

  return (
    <Card className={styles.pluginCard}>
      <div className={styles.pluginCardTop}>
        <span className={styles.pluginIcon} aria-hidden>
          <Icon src={antigravityLogo} size="2.6em" />
        </span>
        <div className={styles.pluginIdentity}>
          <span className={styles.pluginTitle}>
            <span className={styles.pluginName}>{catalog?.group_name?.trim() || "Antigravity (ACP)"}</span>
            <span className={styles.builtinTag}>{t("内置")}</span>
          </span>
          <span className={styles.pluginDescription}>{t("通过本地 agy acp 与回环 MCP 桥接工具调用，无需第三方 OAuth")}</span>
        </div>
        <div className={styles.pluginState}>{stateBadge}</div>
      </div>
      <div className={styles.cardFooter}>
        <span className={styles.footerNote}>{note}</span>
        <div className={styles.footerActions}>
          <Button size="small" onClick={() => navigate("/harness/cursor?acp=1")}>{t("管理模型")}</Button>
        </div>
      </div>
    </Card>
  );
}
