//! Composes the local Agent entry, cloud tunnel and access controls for this computer.
import { useState } from "react";
import { useNavigate } from "react-router-dom";
import { useKeepAliveContext } from "keepalive-for-react";
import { api, type RemoteStatus } from "../../shared/api";
import antigravityIcon from "../../shared/assets/icons/antigravity.svg";
import cursorIcon from "../../shared/assets/icons/cursor.svg";
import { PageActions } from "../../shell/PageActions";
import { PageContent } from "../../shell/layout/PageContent";
import type { VirtualPageSection } from "../../shell/layout/VirtualPage";
import { Button } from "../../shared/ui/Button";
import { Card } from "../../shared/ui/Card";
import { ConfirmDialog } from "../../shared/ui/ConfirmDialog";
import { Icon } from "../../shared/ui/Icon";
import { Modal } from "../../shared/ui/Modal";
import { claudeIcon, openAiIcon, qrCodeIcon, refreshIcon } from "../../shared/ui/icons";
import { Switch } from "../../shared/ui/Switch";
import { AccessLink, Countdown } from "./AccessLink";
import { ApprovalRow, ConnectedClientListRow, PairingLinkListRow } from "./AuthorizedClients";
import { useCloudEnvironments } from "./CloudEnvironments";
import { activePairing, canPair, sortDesktopClientSessions, waitingApprovals } from "./remoteAccess";
import { useRemoteControl } from "./useRemoteControl";
import { WebTunnel } from "./WebTunnel";
import styles from "./RemoteControlPage.module.scss";

export function RemoteControlPage() {
  const { active } = useKeepAliveContext();
  // KeepAlive must not retain a QR credential, password or 2FA challenge after leaving Access.
  return active ? <RemoteAccess /> : null;
}

function RemoteAccess() {
  const navigate = useNavigate();
  const { status, busy, error, credential, pair, update, refresh } = useRemoteControl();
  const machines = useCloudEnvironments(status?.web_tunnel);
  const [confirming, setConfirming] = useState(false);
  const [qrOpen, setQrOpen] = useState(false);
  const [lan, setLan] = useState(false);
  const enabled = status?.enabled ?? false;
  const turn = (next: boolean) => update(() => api.setRemote(next));
  const controls = { busy, update };
  const sections: VirtualPageSection[] = [];
  const activePair = status ? activePairing(status, credential, Date.now()) : null;

  if (error) sections.push({ key: "error", estimatedHeight: 52, content: <Card role="alert" className={styles.item}>
    <span className={styles.error}>{error}</span>
    <Button disabled={busy} onClick={() => void update(api.remote)}>{t("重试")}</Button>
  </Card> });

  if (status) {
    const now = Date.now();
    const pairing = activePair;
    const approvals = waitingApprovals(status.approvals, now);
    const devices = sortDesktopClientSessions(status.devices);

    sections.push({ key: "access", estimatedHeight: 220, content: <Card className={styles.panel}>
      <div className={styles.row}>
        <div className={styles.details}>
          <strong>{t("开启手机遥控")}</strong>
          <small>{enabled
            ? t("关闭后会断开手机并清空手机待发送的消息。已配对设备和本机 Agent 会话会保留。")
            : t("本机可直接进入 Agent。开启遥控后，已配对的手机也能访问工作区。")}</small>
        </div>
        <Switch label={t("开启手机遥控")} checked={enabled} disabled={busy}
          onChange={next => next ? setConfirming(true) : void turn(false)} />
      </div>
      <AgentStatus status={status} refresh={() => void update(api.remote)} busy={busy} />
      {enabled && <div className={styles.lanRow}>
        <Button className={styles.lanButton} disabled={busy} onClick={() => void openQrModal(true)}>
          <Icon icon={qrCodeIcon} size="1.25em" />
          {status.lan_url ? t("局域网已开启 · 扫码配对") : t("局域网配对")}
        </Button>
        <small>{t("同一 Wi-Fi 下用手机浏览器扫码，无需登录。HTTP 未加密，仅限可信网络。关闭手机遥控即可停止。")}</small>
      </div>}
    </Card> });

    if (pairing) sections.push({ key: `pairing:${pairing.id}`, estimatedHeight: pairing.web ? 248 : 104,
      content: <PairingLinkListRow pairing={pairing} {...controls} /> });

    for (const request of approvals) sections.push({ key: `approval:${request.id}`, estimatedHeight: 108,
      content: <ApprovalRow request={request} {...controls} /> });

    const { machine_id, server_url, email, bound } = status.web_tunnel;
    sections.push({ key: `account:${server_url}:${machine_id}:${email}`, estimatedHeight: bound ? 270 : 264,
      content: <WebTunnel status={status} refresh={refresh} {...controls} /> });

    sections.push({ key: "devices", estimatedHeight: devices.length ? 32 : 56,
      content: <div className={styles.group}>
        <strong>{t("已配对设备")}</strong>
        {devices.length === 0 && <small>{t("还没有已配对的手机")}</small>}
      </div> });

    for (const device of devices) sections.push({ key: `device:${device.id}`, estimatedHeight: 84,
      content: <ConnectedClientListRow device={device} {...controls} /> });

    sections.push(...machines);
  } else if (!error) {
    sections.push({ key: "loading", estimatedHeight: 76, content: <Card className={styles.item} role="status">{t("加载中…")}</Card> });
  }

  async function openQrModal(local: boolean) {
    const origin = local ? status?.lan_url : status?.web_tunnel.url;
    if (activePair?.web?.link.startsWith(`${origin}/#`) || await pair(local)) {
      setLan(local);
      setQrOpen(true);
    }
  }

  return <>
    <PageActions>
      <Button size="small" onClick={() => navigate("/remote/agent")}>{t("进入 Agent")}</Button>
      <button
        type="button"
        className={styles.qrAction}
        disabled={!status || !canPair(status) || busy}
        title={t("扫码配对")}
        aria-label={t("扫码配对")}
        onClick={() => void openQrModal(false)}
      >
        <Icon icon={qrCodeIcon} size="1.25em" />
      </button>
    </PageActions>
    <PageContent title={t("手机遥控")} sections={sections} />
    <Modal
      open={qrOpen}
      compact
      busy={busy}
      title={t("扫码配对")}
      closeLabel={t("关闭")}
      onClose={() => setQrOpen(false)}
      secondaryAction={status && (lan || canPair(status)) ? (
        <Button disabled={busy} onClick={() => void pair(lan)}>{t("刷新二维码")}</Button>
      ) : undefined}
    >
      <div className={styles.qrModal}>
        {activePair?.web ? (
          <>
            <img
              className={styles.qrLarge}
              src={`data:image/svg+xml,${encodeURIComponent(activePair.web.svg)}`}
              alt={t("配对二维码")}
            />
            <div className={styles.actions}>
              <strong>{lan ? t("请用手机浏览器扫码") : t("用手机 App 扫码即可连接")}</strong>
              <small className={styles.expiry}><Countdown deadline={activePair.expires_at_ms} /></small>
            </div>
            <small className={styles.qrHint}>
              {t("链接只能使用一次，持有者可直接操作这台电脑上的代理，请勿转发。")}
            </small>
            <div className={styles.actions}>
              <AccessLink value={activePair.web.link} label={t("复制配对链接")} />
              <Button
                disabled={busy}
                onClick={() => void update(() => api.revokeRemotePairing(activePair.id)).then(ok => { if (ok) setQrOpen(false); })}
              >
                {t("撤销链接")}
              </Button>
            </div>
          </>
        ) : (
          <small className={styles.qrHint}>{t("正在生成配对二维码…")}</small>
        )}
      </div>
    </Modal>
    <ConfirmDialog open={confirming} title={t("要开启手机遥控吗？")} busy={busy} confirmLabel={t("开启")}
      onCancel={() => setConfirming(false)} onConfirm={() => void turn(true).then(saved => { if (saved) setConfirming(false); })}>
      {t("配对的手机可以通过 Grok Build、Claude Code、Codex 和 Antigravity 在本机运行命令。接管 Grok Build 期间，由 QueryOne-Byok 处理它自带的远程控制请求。")}
    </ConfirmDialog>
  </>;
}

function AgentStatus({ status, refresh, busy }: { status: RemoteStatus; refresh: () => void; busy: boolean }) {
  const tools = [
    { label: "Grok Build", src: cursorIcon, ready: status.cursor, connected: true },
    { label: "Claude Code", icon: claudeIcon, ready: status.agents.some(a => a.id === "claude_code" && a.available) },
    { label: "Codex", icon: openAiIcon, ready: status.agents.some(a => a.id === "codex" && a.available) },
    { label: "Antigravity", src: antigravityIcon, ready: status.agents.some(a => a.id === "antigravity" && a.available) },
  ];
  return <div className={styles.tools}>
    {tools.map(tool => <div className={styles.tool} key={tool.label}>
      <Icon icon={tool.icon} src={tool.src} size="1.55em" />
      <div className={styles.details}>
        <strong>{tool.label}</strong>
        {tool.connected && !tool.ready ? (
          <button type="button" className={styles.state} disabled={busy} onClick={refresh}
            aria-label={t("刷新连接")} title={t("刷新连接")}>
            {t("未连接")}
            <Icon icon={refreshIcon} size="1.2em" />
          </button>
        ) : <span className={styles.state} data-state={tool.ready ? "online" : "idle"}>
          {tool.connected ? t("已连接") : (tool.ready ? t("已就绪") : t("未安装"))}
        </span>}
      </div>
    </div>)}
  </div>;
}
