//! Turns phone remote control on, pairs phones by QR code and lists those paired.
import { useCallback, useEffect, useState } from "react";
import { useKeepAliveContext } from "keepalive-for-react";
import { api, type PairingLink, type PairingQr, type RelaySettings, type RemoteStatus } from "../../shared/api";
import { Button } from "../../shared/ui/Button";
import { FormField, SecretTextInput, TextInput } from "../../shared/ui/FormControls";
import { Select } from "../../shared/ui/Select";
import { ConfirmDialog } from "../../shared/ui/ConfirmDialog";
import { Switch } from "../../shared/ui/Switch";
import { Tabs } from "../../shared/ui/Tabs";
import { TitledCard } from "../../shared/ui/TitledCard";
import { useMessage } from "../../shared/ui/message";
import styles from "./RemoteControlCard.module.scss";

const REFRESH_INTERVAL_MS = 3_000;

export function RemoteControlCard() {
  const { active } = useKeepAliveContext();
  const message = useMessage();
  const [status, setStatus] = useState<RemoteStatus | null>(null);
  const [pairing, setPairing] = useState<PairingLink | null>(null);
  const [busy, setBusy] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const report = useCallback((cause: unknown) => message(cause instanceof Error ? cause.message : String(cause)), [message]);
  const enabled = status?.enabled ?? false;
  const devices = status?.devices ?? [];

  useEffect(() => {
    if (!active) return;
    let disposed = false;
    void api.remote().then((next) => { if (!disposed) setStatus(next); }, (cause) => { if (!disposed) report(cause); });
    return () => { disposed = true; };
  }, [active, report]);
  useEffect(() => {
    if (!enabled) {
      setPairing(null);
      return;
    }
    if (!active) return;
    let disposed = false;
    let timer: number | null = null;
    const poll = async () => {
      if (document.visibilityState === "visible") {
        await api.remote().then(
          (next) => { if (!disposed) setStatus(next); },
          (cause) => { if (!disposed) report(cause); },
        );
      }
      if (!disposed) timer = window.setTimeout(() => void poll(), REFRESH_INTERVAL_MS);
    };
    const onVisibility = () => {
      if (document.visibilityState === "visible") {
        void api.remote().then(
          (next) => { if (!disposed) setStatus(next); },
          (cause) => { if (!disposed) report(cause); },
        );
      }
    };
    timer = window.setTimeout(() => void poll(), REFRESH_INTERVAL_MS);
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      disposed = true;
      if (timer !== null) window.clearTimeout(timer);
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [active, enabled, report]);
  // The code on screen is spent once a phone has used it.
  useEffect(() => setPairing(null), [devices.length]);

  const run = async (action: () => Promise<void>) => {
    setBusy(true);
    try {
      await action();
    } catch (cause) {
      report(cause);
    } finally {
      setBusy(false);
    }
  };
  const turn = (next: boolean) => run(async () => setStatus(await api.setRemote(next)));
  const saveRelay = (next: RelaySettings) => run(async () => setStatus(await api.setRemoteRelay(next)));
  const remove = (id: string) => run(async () => {
    await api.removeRemoteDevice(id);
    setStatus(await api.remote());
  });

  return <TitledCard title={t("手机遥控")} action={enabled && <Button size="small" disabled={busy} onClick={() => void run(async () => setPairing(await api.pairRemote()))}>{t("配对手机")}</Button>}>
    <div className={styles.content}>
      <div className={styles.row}>
        <div className={styles.details}>
          <strong>{t("开启手机遥控")}</strong>
          <small>{t("用手机浏览器或 App 查看 Cursor 对话、发消息、批准操作和回答提问。登录 QueryOne 账号绑定电脑后，手机浏览器登录同一账号即可固定访问，不同账号严格隔离。不用的手机在下面移除。")}</small>
        </div>
        <Switch label={t("开启手机遥控")} checked={enabled} disabled={!status || busy} onChange={(next) => next ? setConfirming(true) : void turn(false)} />
      </div>
      {status && <WebTunnelSection status={status} busy={busy} run={run} onStatus={setStatus} />}
      {status && <RelayChoice status={status} busy={busy} onSave={saveRelay} />}
      {status?.error && <small className={styles.notice}>{t("浏览器隧道未连接，App 不受影响：{error}", { error: status.error })}</small>}
      {enabled && !status?.cursor && <small className={styles.notice}>
        {t("还没有连上 Cursor。在 Cursor 里打开 Agents Window，可以最小化，不要关闭；还连不上就重启一次 Cursor。")}
      </small>}
      {pairing && <Tabs items={[
        ...(pairing.web ? [{ value: "web", label: t("浏览器"), content: <PairingCode qr={pairing.web} hint={t("用手机相机扫码并在浏览器登录同一 QueryOne 账号。10 分钟内有效，只能配对一台手机；拿到它的人可以操作你的 Cursor，不要转发。")} /> }] : []),
        { value: "app", label: "App", content: <PairingCode qr={pairing.app} hint={t("在 Cursor BYOK App 里扫码。10 分钟内有效，只能配对一台手机；拿到它的人可以操作你的 Cursor，不要转发。")} /> },
      ]} />}
      {devices.map((device) => <div className={styles.row} key={device.id}>
        <div className={styles.details}>
          <strong>{device.name}</strong>
          <small>{new Date(device.paired_at_ms).toLocaleString()}</small>
        </div>
        <Button size="small" disabled={busy} onClick={() => void remove(device.id)}>{t("移除")}</Button>
      </div>)}
    </div>
    <ConfirmDialog open={confirming} title={t("要开启手机遥控吗？")} busy={busy} cancelLabel={t("取消")} confirmLabel={t("开启")}
      onCancel={() => setConfirming(false)} onConfirm={() => void turn(true).then(() => setConfirming(false))}>
      {t("配对的手机可以让 Cursor 在这台电脑上运行命令。Cursor BYOK 接管 Cursor 期间，Cursor 自带的远程控制一直由 Cursor BYOK 应答。")}
    </ConfirmDialog>
  </TitledCard>;
}

function WebTunnelSection({ status, busy, run, onStatus }: {
  status: RemoteStatus;
  busy: boolean;
  run: (action: () => Promise<void>) => Promise<void>;
  onStatus: (next: RemoteStatus) => void;
}) {
  const tunnel = status.web_tunnel;
  const [serverUrl, setServerUrl] = useState(tunnel.server_url || tunnel.public_url);
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [tempToken, setTempToken] = useState<string | null>(null);
  const [totpCode, setTotpCode] = useState("");

  const submitLogin = (event: React.FormEvent) => {
    event.preventDefault();
    if (!email.trim() || !password) return;
    void run(async () => {
      const res = await api.loginRemoteWebTunnel({ server_url: serverUrl.trim(), email: email.trim(), password });
      onStatus(res.status);
      if (res.requires_2fa && res.temp_token) {
        setTempToken(res.temp_token);
        setTotpCode("");
      } else {
        setPassword("");
        setTempToken(null);
      }
    });
  };

  const submit2fa = (event: React.FormEvent) => {
    event.preventDefault();
    if (!tempToken || !totpCode.trim()) return;
    void run(async () => {
      const res = await api.loginRemoteWebTunnel2fa({ server_url: serverUrl.trim(), temp_token: tempToken, totp_code: totpCode.trim() });
      onStatus(res.status);
      setPassword("");
      setTotpCode("");
      setTempToken(null);
    });
  };

  const unbind = () => void run(async () => {
    onStatus(await api.logoutRemoteWebTunnel());
    setTempToken(null);
  });

  if (tunnel.bound) {
    const stateText = status.enabled
      ? (tunnel.connected ? t("已连接") : t("连接中"))
      : t("已绑定，开启手机遥控后自动连接");
    return <div className={styles.row}>
      <div className={styles.details}>
        <strong>{t("浏览器中继账号")}</strong>
        <small>{`${tunnel.email || tunnel.machine_id} · ${stateText}`}</small>
        {tunnel.url && <small>{tunnel.url}</small>}
      </div>
      <Button size="small" disabled={busy} onClick={unbind}>{t("解绑")}</Button>
    </div>;
  }

  if (tempToken) {
    return <>
      <div className={styles.row}>
        <div className={styles.details}>
          <strong>{t("浏览器中继账号")}</strong>
          <small>{t("请输入 QueryOne 两步验证码完成绑定。")}</small>
        </div>
      </div>
      <form className={styles.relay} onSubmit={submit2fa}>
        <FormField label={t("两步验证码")}>
          <TextInput value={totpCode} placeholder="000000" spellCheck={false} onChange={(e) => setTotpCode(e.target.value)} />
        </FormField>
        <Button size="small" type="submit" disabled={busy || !totpCode.trim()}>{t("验证并绑定")}</Button>
        <Button size="small" type="button" disabled={busy} onClick={() => setTempToken(null)}>{t("返回")}</Button>
      </form>
    </>;
  }

  return <>
    <div className={styles.row}>
      <div className={styles.details}>
        <strong>{t("浏览器中继账号")}</strong>
        <small>{t("登录 QueryOne 账号后，手机浏览器可通过 {url} 直接访问这台电脑（无需 cloudflared）。", { url: tunnel.public_url })}</small>
      </div>
    </div>
    <form className={styles.webLogin} onSubmit={submitLogin}>
      <FormField label={t("中继服务器")}>
        <TextInput value={serverUrl} placeholder={tunnel.public_url} spellCheck={false} onChange={(e) => setServerUrl(e.target.value)} />
      </FormField>
      <FormField label={t("QueryOne 邮箱")}>
        <TextInput value={email} placeholder="you@example.com" spellCheck={false} onChange={(e) => setEmail(e.target.value)} />
      </FormField>
      <FormField label={t("密码")}>
        <SecretTextInput value={password} autoComplete="current-password" onChange={(e) => setPassword(e.target.value)} />
      </FormField>
      <Button size="small" type="submit" disabled={busy || !email.trim() || !password}>{t("登录并绑定")}</Button>
    </form>
  </>;
}

type RelayMode = "public" | "custom" | "off";

const NO_RELAY: RelaySettings = { address: "", token: "" };

function modeOf(relay: RelaySettings, publicRelay: string): RelayMode {
  if (!relay.address) return "off";
  return relay.address === publicRelay && !relay.token ? "public" : "custom";
}

/** The public relay, one of the user's own, or none; a change counts from the next time remote control is turned on. */
function RelayChoice({ status, busy, onSave }: { status: RemoteStatus; busy: boolean; onSave: (relay: RelaySettings) => Promise<void> }) {
  const saved = modeOf(status.relay, status.public_relay);
  // What is typed for a relay of one's own, until it is saved.
  const [draft, setDraft] = useState<RelaySettings | null>(null);
  const mode = draft ? "custom" : saved;
  const choose = (next: string) => {
    if (next === "custom") return setDraft(saved === "custom" ? status.relay : NO_RELAY);
    setDraft(null);
    void onSave(next === "off" ? NO_RELAY : { address: status.public_relay, token: "" });
  };
  const notes: Record<RelayMode, string> = {
    public: t("手机和电脑不在同一网络时，由 BaoCode 的公共中继转发，它读不到对话内容。"),
    custom: t("用你自己的 iroh 中继转发，它读不到对话内容。"),
    off: t("不用中继，App 只能和电脑在同一网络时使用。"),
  };
  const shown = draft ?? status.relay;
  return <>
    <div className={styles.row}>
      <div className={styles.details}>
        <strong>{t("App 中继")}</strong>
        <small>{notes[mode]}{status.enabled ? t("关掉再打开手机遥控后生效。") : ""}</small>
      </div>
      <div className={styles.control}>
        <Select ariaLabel={t("App 中继")} value={mode} disabled={busy} onChange={choose} options={[
          { value: "public", label: t("默认（BaoCode）") },
          { value: "custom", label: t("自定义") },
          { value: "off", label: t("关闭") },
        ]} />
      </div>
    </div>
    {mode === "custom" && <form className={styles.relay} onSubmit={(event) => { event.preventDefault(); if (draft?.address.trim()) void onSave(draft).then(() => setDraft(null)); }}>
      <FormField label={t("中继地址")}>
        <TextInput value={shown.address} placeholder="https://relay.example.com" spellCheck={false} onChange={(event) => setDraft({ ...shown, address: event.target.value })} />
      </FormField>
      <FormField label={t("中继令牌")}>
        <SecretTextInput value={shown.token} autoComplete="off" onChange={(event) => setDraft({ ...shown, token: event.target.value })} />
      </FormField>
      <Button size="small" type="submit" disabled={busy || !draft?.address.trim()}>{t("保存")}</Button>
    </form>}
  </>;
}

function PairingCode({ qr, hint }: { qr: PairingQr; hint: string }) {
  return <div className={styles.pairing}>
    <img src={`data:image/svg+xml,${encodeURIComponent(qr.svg)}`} alt={t("配对二维码")} />
    <small>{hint}</small>
  </div>;
}
