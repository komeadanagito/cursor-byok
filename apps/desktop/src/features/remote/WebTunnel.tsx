//! Renders T3's cloud link and retry state using QueryOne's account and two-step login.
import { useEffect, useState } from "react";
import { api, type RemoteStatus, type WebTunnelStatus } from "../../shared/api";
import { Button } from "../../shared/ui/Button";
import { Card } from "../../shared/ui/Card";
import { ConfirmDialog } from "../../shared/ui/ConfirmDialog";
import { FormField, SecretTextInput, TextInput } from "../../shared/ui/FormControls";
import { Icon } from "../../shared/ui/Icon";
import { refreshIcon } from "../../shared/ui/icons";
import { AccessLink, Countdown } from "./AccessLink";
import { HostRequest, HostRequestError } from "./HostRequestPanel";
import { hostRequestTarget } from "./hostRequest";
import { useHostRequest } from "./useHostRequest";
import { relayOrigin, verificationChallenge } from "./remoteAccess";
import type { UpdateRemote } from "./useRemoteControl";
import styles from "./RemoteControlPage.module.scss";

type Props = { status: RemoteStatus; busy: boolean; update: UpdateRemote; refresh: () => void };

function tunnelLabel(phase: WebTunnelStatus["phase"]) {
  switch (phase) {
    case "unbound": return t("未绑定账号");
    case "disabled": return t("已绑定，开启手机遥控后自动连接");
    case "connecting": return t("正在连接中继");
    case "connected": return t("隧道已连接");
    case "retrying": return t("连接已中断");
    case "rejected": return t("登录已失效");
    case "failed": return t("隧道连接失败");
  }
}

function diagnosis(cause: WebTunnelStatus["reachability"]["cause"]) {
  switch (cause) {
    case "not_linked": return t("请先绑定中继账号");
    case "connector_not_running": return t("请开启手机遥控");
    case "connector_not_ready": return t("隧道尚未就绪");
    case "dns_failed": return t("无法解析中继域名，请检查服务器地址和 DNS");
    case "timeout": return t("连接超时，请检查网络后重试");
    case "edge_unreachable": return t("无法访问中继，请检查网络和服务器状态");
    case "origin_unreachable": return t("中继无法连接这台电脑，请重新连接隧道");
    case "unexpected_response": return t("中继响应异常，请检查服务器地址");
    case "unauthorized": return t("中继拒绝了访问，请重新登录");
    case null: return t("无法连接中继");
  }
}

export function WebTunnel({ status, busy, update, refresh }: Props) {
  const [unbind, setUnbind] = useState(false);
  const [signIn, setSignIn] = useState(false);
  const { web_tunnel: tunnel } = status;
  const { phase, reachability, url } = tunnel;
  const identity = tunnel.email || tunnel.machine_id;
  const retry = phase === "retrying" || phase === "failed";
  const connected = phase === "connected";
  const check = () => update(api.checkRemoteReachability);

  if (!tunnel.bound || signIn) {
    return <RelayLogin tunnel={tunnel} busy={busy} update={update} refresh={refresh} onClose={() => setSignIn(false)} />;
  }

  return <Card className={styles.panel}>
    <div className={styles.row}>
      <span className={styles.avatar} aria-hidden="true">{identity.slice(0, 1).toUpperCase()}</span>
      <div className={styles.details}>
        <div className={styles.actions}>
          <strong>{identity}</strong>
          <span className={styles.state} data-state={connected ? "online" : retry || phase === "rejected" ? "error" : "idle"}>
            {tunnelLabel(phase)}
          </span>
        </div>
        <small>{t("QueryOne 浏览器中继账号 · {server}", { server: tunnel.server_url })}</small>
      </div>
      <div className={styles.actions}>
        {phase !== "rejected" && <Button onClick={() => setSignIn(true)} disabled={busy}>{t("切换账号")}</Button>}
        <Button onClick={() => setUnbind(true)} disabled={busy}>{t("解绑")}</Button>
      </div>
    </div>
    {connected && url && <div className={styles.address}>
      <div className={styles.details}>
        <small>{t("固定访问地址")}</small>
        <code dir="ltr">{url}</code>
      </div>
      <AccessLink key={url} value={url} label={t("复制访问地址")} />
    </div>}
    {connected && <div className={styles.row}>
      <div className={styles.details} role="status">
        {reachability.status === "unreachable"
          ? <span className={styles.error}>{diagnosis(reachability.cause)}</span>
          : reachability.status === "reachable"
            ? <span className={styles.state} data-state="online">{t("连接正常")}</span>
            : <small>{t("检查手机能否通过中继访问这台电脑")}</small>}
        {reachability.checked_at_ms != null && <small>
          {t("上次检查 {time}", { time: new Date(reachability.checked_at_ms).toLocaleTimeString(document.documentElement.lang) })}
        </small>}
      </div>
      <Button disabled={busy} onClick={() => void check()}>{t("检查连接")}</Button>
    </div>}
    {(status.error || retry || phase === "rejected") && <div className={styles.row}>
      <div className={styles.details} role="status">
        {status.error && <span className={styles.error}>{status.error}</span>}
        {retry && <small className={styles.actions}>
          {t("已尝试 {count} 次", { count: tunnel.attempt })}
          {tunnel.retry_at_ms !== null && <Countdown deadline={tunnel.retry_at_ms} retry />}
        </small>}
      </div>
      {retry && <Button disabled={busy} onClick={() => void update(api.retryRemoteWebTunnel)}>
        <Icon icon={refreshIcon} size="1.1em" />{t("立即重试")}
      </Button>}
      {phase === "rejected" && <Button variant="primary" disabled={busy} onClick={() => setSignIn(true)}>{t("重新登录")}</Button>}
    </div>}
    <ConfirmDialog open={unbind} title={t("解绑中继账号？")} confirmLabel={t("解绑")} busy={busy}
      onCancel={() => setUnbind(false)} onConfirm={() => void update(api.logoutRemoteWebTunnel)}>
      {t("解绑会断开中继连接并撤销所有设备的配对。")}
    </ConfirmDialog>
  </Card>;
}

function RelayLogin({ tunnel, busy: updating, update, refresh, onClose }: Omit<Props, "status"> & {
  tunnel: WebTunnelStatus;
  onClose: () => void;
}) {
  const [server, setServer] = useState(tunnel.server_url || tunnel.public_url);
  const [email, setEmail] = useState(tunnel.email);
  const [password, setPassword] = useState("");
  const [challenge, setChallenge] = useState<ReturnType<typeof verificationChallenge>>(null);
  const [code, setCode] = useState("");
  const [passwordless, setPasswordless] = useState(false);
  const host = useHostRequest(!tunnel.bound && !updating && !challenge);
  const busy = updating || host.busy;
  const origin = relayOrigin(server);
  const target = hostRequestTarget(server, email);
  const switchLogin = (next: boolean) => {
    host.reset();
    setPassword("");
    setPasswordless(next);
  };

  useEffect(() => {
    // Another window can start a request while the password form is open.
    if (host.request) setPassword("");
  }, [host.request?.request_id]);

  const submit = (event: React.FormEvent) => {
    event.preventDefault();
    if (busy || !origin || host.request) return;
    if (passwordless) {
      if (target) void host.create(target);
      return;
    }
    if (challenge ? !code.trim() || origin !== challenge.origin : !email.trim() || !password) return;
    void update(async () => {
      setPassword("");
      setCode("");
      const res = challenge
        ? await api.loginRemoteWebTunnel2fa({ server_url: challenge.origin, temp_token: challenge.token, totp_code: code.trim() })
        : await api.loginRemoteWebTunnel({ server_url: origin, email: email.trim(), password });
      const next = verificationChallenge(res, origin);
      setChallenge(next);
      if (!next) onClose();
      return res.status;
    });
  };

  return <Card className={styles.login}>
    <div className={styles.identity}>
      <div className={styles.brandRow} aria-label="QueryOne api remote">
        <strong className={styles.wordmark}>QueryOne<small>api</small></strong>
        <span className={styles.brandBadge}>remote</span>
      </div>
      <span>{challenge ? t("请输入 QueryOne 两步验证码完成这台电脑的绑定。")
        : host.request?.status === "approved" ? t("请保持电脑联网，绑定完成后会自动刷新。")
        : host.request?.status === "pending" ? t("在另一台设备上用同一账号登录中继，核对电脑名称和匹配码后批准。")
        : passwordless && !host.request ? t("发送申请后，在另一台已登录的设备上批准这台电脑。")
        : t("登录后可用手机扫码配对，或从其他设备申请访问。")}</span>
      <small dir="ltr">{host.request?.server_url ?? challenge?.origin ?? origin}</small>
      {tunnel.bound && <small className={styles.error}>{t("更换账号或中继服务器会撤销所有设备的配对。")}</small>}
    </div>
    {host.request
      ? <HostRequest request={host.request} host={host} busy={busy} update={update} refresh={refresh} onBack={switchLogin} />
      : <form className={styles.form} onSubmit={submit}>
      {challenge ? <>
        <FormField label={t("两步验证码")}>
          <TextInput className={styles.code} autoFocus autoComplete="one-time-code" inputMode="numeric" spellCheck={false}
            value={code} disabled={busy} onChange={event => setCode(event.target.value)} />
        </FormField>
        <div className={styles.actions}>
          <Button disabled={busy} onClick={() => { setChallenge(null); setCode(""); }}>{t("返回")}</Button>
          <Button variant="primary" type="submit" disabled={busy || !code.trim()}>{busy ? t("验证中…") : t("验证并绑定")}</Button>
        </div>
      </> : <>
        <FormField label={t("QueryOne 邮箱")}>
          <TextInput type="email" value={email} placeholder="you@example.com" disabled={busy}
            autoComplete="username" spellCheck={false} onChange={event => setEmail(event.target.value)} />
        </FormField>
        {!passwordless && <FormField label={t("密码")}>
          <SecretTextInput value={password} placeholder={t("输入账号密码")} autoComplete="current-password"
            disabled={busy} onChange={event => setPassword(event.target.value)} />
        </FormField>}
        <details className={styles.server}>
          <summary>{t("中继服务器")}</summary>
          <TextInput type="url" aria-label={t("中继服务器")} autoComplete="off" value={server} disabled={busy}
            aria-invalid={!origin} spellCheck={false} onChange={event => {
              // A password typed for one relay must never follow an edited destination.
              setPassword("");
              setServer(event.target.value);
            }} />
          {!origin && <small role="alert" className={styles.error}>{t("请输入 HTTPS 根地址，本机回环地址也可使用 HTTP")}</small>}
        </details>
        {(passwordless || host.error === "changed") && <HostRequestError error={host.error} retry={host.retry} />}
        <div className={styles.actions}>
          {tunnel.bound ? <Button disabled={busy} onClick={onClose}>{t("取消")}</Button>
            : <Button disabled={busy} onClick={() => switchLogin(!passwordless)}>
              {passwordless ? t("密码登录") : t("免密码绑定")}
            </Button>}
          {passwordless ? <Button variant="primary" type="submit" disabled={busy || !target}>
            {busy ? t("申请中…") : t("申请绑定")}
          </Button> : <Button variant="primary" type="submit" disabled={busy || !email.trim() || !password || !origin}>
            {busy ? t("登录中…") : t("登录并绑定")}
          </Button>}
        </div>
      </>}
    </form>}
  </Card>;
}
