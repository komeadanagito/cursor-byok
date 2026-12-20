//! Displays one-use pairing links, approval requests and revocable client sessions.
import { useState } from "react";
import { api, type RemoteStatus } from "../../shared/api";
import { Button } from "../../shared/ui/Button";
import { Card } from "../../shared/ui/Card";
import { ConfirmDialog } from "../../shared/ui/ConfirmDialog";
import { AccessLink, Countdown } from "./AccessLink";
import type { activePairing } from "./remoteAccess";
import type { UpdateRemote } from "./useRemoteControl";
import styles from "./RemoteControlPage.module.scss";

type Commands = { busy: boolean; update: UpdateRemote };

export function PairingLinkListRow({ pairing, busy, update }: Commands & {
  pairing: NonNullable<ReturnType<typeof activePairing>>;
}) {
  return <Card className={styles.item}>
    {pairing.web && <img className={styles.qr} src={`data:image/svg+xml,${encodeURIComponent(pairing.web.svg)}`} alt={t("配对二维码")} />}
    <div className={styles.stack}>
      <div className={styles.actions}>
        <strong>{pairing.web ? t("扫码配对") : t("配对链接已创建")}</strong>
        <small className={styles.expiry}><Countdown deadline={pairing.expires_at_ms} /></small>
      </div>
      <small>{pairing.web
        ? t("请在手机上登录同一账号后扫码。链接只能使用一次，持有者可直接操作这台电脑上的代理，请勿转发。")
        : t("此链接只能在创建时查看。重新配对会使原链接失效。")}</small>
      <div className={styles.actions}>
        {pairing.web && <AccessLink value={pairing.web.link} label={t("复制配对链接")} />}
        <Button disabled={busy} onClick={() => void update(() => api.revokeRemotePairing(pairing.id))}>{t("撤销链接")}</Button>
      </div>
    </div>
  </Card>;
}

// Mirrors ConnectDeviceApprovalSettings. Keep the code a string to preserve leading zeros.
export function ApprovalRow({ request, busy, update }: Commands & { request: RemoteStatus["approvals"][number] }) {
  const decide = (allow: boolean) => update(() => api.decideRemoteApproval(request.id, allow));
  return <Card className={styles.item}>
    <div className={styles.details}>
      <div className={styles.actions}>
        <strong>{t("{name} 请求访问", { name: request.name })}</strong>
        <small className={styles.expiry}><Countdown deadline={request.expires_at_ms} /></small>
      </div>
      <span className={styles.code}>{request.code}</span>
      <small>{t("请核对设备上显示的验证码，一致后再批准。")}</small>
    </div>
    <div className={styles.actions}>
      <Button disabled={busy} onClick={() => void decide(false)} aria-label={t("拒绝 {name}", { name: request.name })}>{t("拒绝")}</Button>
      <Button disabled={busy} variant="primary" onClick={() => void decide(true)} aria-label={t("批准 {name}", { name: request.name })}>{t("批准")}</Button>
    </div>
  </Card>;
}

export function ConnectedClientListRow({ device, busy, update }: Commands & { device: RemoteStatus["devices"][number] }) {
  const [removing, setRemoving] = useState(false);
  const revoke = () => update(async () => {
    await api.removeRemoteDevice(device.id);
    return api.remote();
  });
  return <Card className={styles.item}>
    <div className={styles.details}>
      <div className={styles.actions}>
        <strong>{device.name}</strong>
        <span className={styles.state} data-state={device.online ? "online" : "idle"}>{device.online ? t("在线") : t("离线")}</span>
      </div>
      <small>{t("配对于 {time}", { time: new Date(device.paired_at_ms).toLocaleString(document.documentElement.lang) })}</small>
    </div>
    <Button disabled={busy} onClick={() => setRemoving(true)} aria-label={t("移除 {name}", { name: device.name })}>{t("移除")}</Button>
    <ConfirmDialog open={removing} title={t("移除 {name}？", { name: device.name })} busy={busy} confirmLabel={t("移除")}
      onCancel={() => setRemoving(false)} onConfirm={() => void revoke()}>
      {t("此设备会立即断开，再次访问时需要扫码或重新申请批准。")}
    </ConfirmDialog>
  </Card>;
}
