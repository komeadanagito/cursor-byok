//! Shows whether a browser is connected; the extension connects by itself.
import { useEffect, useState } from "react";
import { useKeepAliveContext } from "keepalive-for-react";
import { api } from "../../shared/api";
import { TitledCard } from "../../shared/ui/TitledCard";
import styles from "./CommitSettingsCard.module.scss";

const REFRESH_INTERVAL_MS = 3_000;

export function BrowserDevToolsCard() {
  const { active } = useKeepAliveContext();
  const [connected, setConnected] = useState<boolean | null>(null);
  useEffect(() => {
    if (!active) return;
    let disposed = false;
    let timer: number | null = null;
    const poll = async () => {
      if (document.visibilityState === "visible") {
        await api.browserDevTools().then(
          (status) => { if (!disposed) setConnected(status.connected); },
          () => { if (!disposed) setConnected(null); },
        );
      }
      if (!disposed) timer = window.setTimeout(() => void poll(), REFRESH_INTERVAL_MS);
    };
    const onVisibility = () => {
      if (document.visibilityState === "visible") {
        void api.browserDevTools().then(
          (status) => { if (!disposed) setConnected(status.connected); },
          () => { if (!disposed) setConnected(null); },
        );
      }
    };
    void poll();
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      disposed = true;
      if (timer !== null) window.clearTimeout(timer);
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [active]);
  return <TitledCard title={t("浏览器 DevTools")}>
    <div className={styles.content}>
      <div className={styles.row}>
        <div className={styles.details}>
          <strong>{t("Chrome 扩展")}</strong>
          <small>{t("装好扩展就会自动连接，不用配对。Grok Build 会自己打开网页，或把你已打开的网页放进蓝色「Grok Build」标签组；拖出标签组就收回了。")}</small>
        </div>
        <span className={styles.value}>{connected === null ? t("加载中…") : connected ? t("已连接") : t("未连接")}</span>
      </div>
    </div>
  </TitledCard>;
}
