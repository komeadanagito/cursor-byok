//! Displays the requesting computer's half of T3's verified host approval flow.
import { useEffect, useRef } from "react";
import { api, type RemoteHostRequest } from "../../shared/api";
import { Button } from "../../shared/ui/Button";
import { AccessLink } from "./AccessLink";
import { isActiveHostRequestStatus } from "./hostRequest";
import { relayOrigin } from "./remoteAccess";
import type { useHostRequest } from "./useHostRequest";
import type { UpdateRemote } from "./useRemoteControl";
import styles from "./RemoteControlPage.module.scss";

type Host = ReturnType<typeof useHostRequest>;

function requestLabel(status: RemoteHostRequest["status"]) {
  switch (status) {
    case "pending": return t("等待批准");
    case "approved": return t("已批准，正在绑定");
    case "linked": return t("电脑已绑定");
    case "denied": return t("绑定申请被拒绝");
    case "cancelled": return t("绑定申请已取消");
    case "expired": return t("绑定申请已过期");
    case "failed": return t("电脑绑定失败");
  }
}

export function HostRequestError({ error, retry }: Pick<Host, "error" | "retry">) {
  if (!error) return null;
  return <div className={styles.row} role="alert">
    <small className={styles.error}>
      {error === "cancel" ? t("取消失败，请重试")
        : error === "changed" ? t("其他窗口已更改申请，请刷新页面查看。")
        : error === "load" ? t("暂时无法获取绑定申请")
        : t("暂时无法申请绑定，请稍后重试或使用密码登录。")}
    </small>
    {error === "load" && <Button size="small" onClick={retry}>{t("重试")}</Button>}
  </div>;
}

export function HostRequest({ request, host, busy, update, refresh, onBack }: {
  request: RemoteHostRequest;
  host: Host;
  busy: boolean;
  update: UpdateRemote;
  refresh: () => void;
  onBack: (passwordless: boolean) => void;
}) {
  const { status, expires_at_ms } = request;
  const active = isActiveHostRequestStatus(status);
  const origin = relayOrigin(request.server_url);
  const linked = status === "linked";
  const refreshed = useRef(false);
  useEffect(() => {
    if (!linked || refreshed.current) return;
    refreshed.current = true;
    refresh();
  }, [linked, refresh]);

  return <div className={styles.form} data-host-request-status={status}>
    <div className={styles.row}>
      <strong role="status" key={status} className={styles.enrollment}>{requestLabel(status)}</strong>
      <small dir="ltr">{request.email}</small>
    </div>
    {active && origin && <>
      <div className={styles.match}>
        <small>{t("匹配码")}</small>
        <code data-host-code dir="ltr">{request.code}</code>
      </div>
      <small>{t("{time} 过期", { time: new Date(expires_at_ms).toLocaleString(document.documentElement.lang, {
        dateStyle: "short", timeStyle: "short",
      }) })}</small>
    </>}
    <HostRequestError error={host.error} retry={host.retry} />
    <div className={styles.actions}>
      {active ? <>
        <Button disabled={busy} onClick={() => void host.cancel()}>{t("取消申请")}</Button>
        {origin && <AccessLink value={`${origin}/`} label={t("复制中继地址")} />}
      </> : linked ? <Button disabled={busy} onClick={() => void update(api.remote)}>{t("刷新状态")}</Button> : <>
        <Button disabled={busy} onClick={() => onBack(false)}>{t("密码登录")}</Button>
        <Button disabled={busy} variant="primary" onClick={() => onBack(true)}>{t("重新申请")}</Button>
      </>}
    </div>
  </div>;
}
