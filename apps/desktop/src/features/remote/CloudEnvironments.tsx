//! Discovers other account machines and opens their same-origin QueryOne connections.
import { useEffect, useState } from "react";
import { api, type RemoteActivity, type RemoteEnvironments, type WebTunnelStatus } from "../../shared/api";
import { Button } from "../../shared/ui/Button";
import { Card } from "../../shared/ui/Card";
import { Icon } from "../../shared/ui/Icon";
import { refreshIcon } from "../../shared/ui/icons";
import { useMessage } from "../../shared/ui/message";
import type { VirtualPageSection } from "../../shell/layout/VirtualPage";
import { cloudEnvironmentRows, environmentActivity } from "./remoteAccess";
import styles from "./RemoteControlPage.module.scss";

type Discovery = {
  account: string;
  refreshing: boolean;
  data: RemoteEnvironments | null;
  failed: boolean;
};

export function useCloudEnvironments(tunnel: WebTunnelStatus | undefined): VirtualPageSection[] {
  const account = tunnel?.bound ? JSON.stringify([tunnel.server_url, tunnel.machine_id, tunnel.email]) : null;
  const [discovery, setDiscovery] = useState<Discovery | null>(null);
  const [revision, setRevision] = useState(0);

  // Adapted from CloudEnvironmentConnectRows. While no machine is listed, a new
  // one should appear without a reload. A hidden page must not keep polling.
  useEffect(() => {
    if (!account || !tunnel) {
      setDiscovery(null);
      return;
    }
    let timer: number | undefined;
    let disposed = false;
    let pending = false;
    const refresh = async () => {
      if (disposed || pending || document.hidden) return;
      clearTimeout(timer);
      pending = true;
      setDiscovery(previous => ({
        account, data: previous?.account === account ? previous.data : null, refreshing: true, failed: false,
      }));
      try {
        const data = await api.remoteEnvironments();
        if (disposed) return;
        setDiscovery({ account, data, refreshing: false, failed: false });
        if (data.supported && !document.hidden) {
          const listed = cloudEnvironmentRows(data.environments, tunnel).length > 0;
          timer = window.setTimeout(refresh, listed ? 15000 : 5000);
        }
      } catch {
        if (!disposed) setDiscovery({ account, data: null, refreshing: false, failed: true });
      } finally {
        pending = false;
      }
    };
    const onVisibilityChange = () => {
      clearTimeout(timer);
      if (!document.hidden) void refresh();
    };
    void refresh();
    window.addEventListener("focus", refresh);
    document.addEventListener("visibilitychange", onVisibilityChange);
    return () => {
      disposed = true;
      clearTimeout(timer);
      window.removeEventListener("focus", refresh);
      document.removeEventListener("visibilitychange", onVisibilityChange);
    };
  }, [account, revision]);

  if (!account || !tunnel) return [];
  const current = discovery?.account === account ? discovery : null;
  const data = current?.data;
  const machines = data?.supported ? cloudEnvironmentRows(data.environments, tunnel) : [];
  const refreshing = !current || current.refreshing;
  const summary = current?.failed ? t("暂时无法获取电脑列表")
    : !data ? t("正在查找其他电脑…")
    : !data.supported ? t("此中继未提供电脑列表")
    : machines.length ? t("其他电脑 · {count}", { count: machines.length })
    : t("此账号还没有其他电脑");

  return [{
    key: "environments",
    estimatedHeight: 56,
    content: <div className={styles.group}>
      <strong role="status">{summary}</strong>
      <Button size="small" disabled={refreshing} onClick={() => setRevision(value => value + 1)}>
        <Icon icon={refreshIcon} size="1em" />
        {refreshing ? t("刷新中…") : t("刷新电脑列表")}
      </Button>
    </div>,
  }, ...machines.map(machine => ({
    key: `environment:${account}:${machine.id}`,
    estimatedHeight: 76,
    content: <CloudEnvironmentRow machine={machine} />,
  }))];
}

function activityLabel(phase: keyof RemoteActivity, count: number) {
  switch (phase) {
    case "waiting_for_approval": return t("待批准 {count}", { count });
    case "waiting_for_input": return t("待输入 {count}", { count });
    case "failed": return t("失败 {count}", { count });
    case "running": return t("运行中 {count}", { count });
    case "completed": return t("已完成 {count}", { count });
  }
}

function CloudEnvironmentRow({ machine }: { machine: RemoteEnvironments["environments"][number] }) {
  const [opening, setOpening] = useState(false);
  const message = useMessage();
  const connect = async () => {
    setOpening(true);
    try {
      await api.openExternalUrl(machine.url);
    } catch (cause) {
      message(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setOpening(false);
    }
  };
  return <Card className={styles.item}>
    <div className={styles.details}>
      <strong>{machine.name}</strong>
      <div className={styles.actions}>
        <span className={styles.state} data-state={machine.online ? "online" : "idle"}>
          {machine.online ? t("在线") : t("离线")}
        </span>
        {environmentActivity(machine).map(({ phase, count }) =>
          <span key={phase} data-activity={phase} className={styles.activity}>{activityLabel(phase, count)}</span>
        )}
      </div>
    </div>
    <Button disabled={!machine.online || opening} onClick={() => void connect()} aria-label={t("连接 {name}", { name: machine.name })}>
      {opening ? t("连接中") : t("连接")}
    </Button>
  </Card>;
}
