//! Dedicated page for phone remote control, QueryOne web tunnel sign-in, QR pairing, and device management.
import { useCallback, useEffect, useState } from "react";
import { useKeepAliveContext } from "keepalive-for-react";
import { api, type PairingLink, type PairingQr, type RelaySettings, type RemoteStatus } from "../../shared/api";
import { PageActions } from "../../shell/PageActions";
import { PageContent } from "../../shell/layout/PageContent";
import { Button } from "../../shared/ui/Button";
import { Card } from "../../shared/ui/Card";
import { ConfirmDialog } from "../../shared/ui/ConfirmDialog";
import { FormField, SecretTextInput, TextInput } from "../../shared/ui/FormControls";
import { Icon } from "../../shared/ui/Icon";
import { Select } from "../../shared/ui/Select";
import { Switch } from "../../shared/ui/Switch";
import { Tabs } from "../../shared/ui/Tabs";
import { TitledCard } from "../../shared/ui/TitledCard";
import { checkIcon, copyIcon } from "../../shared/ui/icons";
import { useMessage } from "../../shared/ui/message";
import styles from "./RemoteControlPage.module.scss";

const REFRESH_INTERVAL_MS = 3_000;

export function RemoteControlPage() {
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

  const tunnel = status?.web_tunnel;
  const tunnelTone = !tunnel?.bound ? "idle" : !enabled ? "ready" : tunnel.connected ? "ok" : "warn";
  const tunnelLabel = !tunnel?.bound
    ? t("未绑定账号")
    : !enabled
    ? t("已绑定")
    : tunnel.connected
    ? t("隧道已连接")
    : t("隧道连接中");

  const content = (
    <div className={styles.page}>
      <PageActions>
        {enabled && (
          <Button variant="primary" size="small" disabled={busy} onClick={() => void run(async () => setPairing(await api.pairRemote()))}>
            {t("配对手机")}
          </Button>
        )}
      </PageActions>

      <Card className={styles.heroCard}>
        <div className={styles.heroTop}>
          <div className={styles.heroCopy}>
            <strong>{t("开启手机遥控")}</strong>
          </div>
          <Switch label={t("开启手机遥控")} checked={enabled} disabled={!status || busy} onChange={(next) => next ? setConfirming(true) : void turn(false)} />
        </div>
        <div className={styles.statusStrip}>
          <span className={styles.statusPill} data-tone={enabled ? "ok" : "idle"}>
            <span className={styles.dot} aria-hidden="true" />
            {enabled ? t("遥控已开启") : t("遥控已关闭")}
          </span>
          <span className={styles.statusPill} data-tone={tunnelTone}>
            <span className={styles.dot} aria-hidden="true" />
            {tunnelLabel}
          </span>
          <span className={styles.statusPill} data-tone={status?.cursor ? "ok" : enabled ? "warn" : "idle"}>
            <span className={styles.dot} aria-hidden="true" />
            {status?.cursor ? t("Grok Build 已连接") : t("Grok Build 未连接")}
          </span>
        </div>
        {status?.error && (
          <div className={styles.callout} data-tone="warn">
            {t("浏览器隧道未连接，App 不受影响：{error}", { error: status.error })}
          </div>
        )}
      </Card>

      {pairing && (
        <TitledCard
          title={t("扫码配对")}
          action={<Button size="small" onClick={() => setPairing(null)}>{t("收起")}</Button>}
        >
          <div className={styles.pairingBody}>
            <Tabs items={[
              ...(pairing.web ? [{ value: "web", label: t("浏览器"), content: <PairingCode qr={pairing.web} hint={t("用手机相机扫码并在浏览器登录同一 QueryOne 账号。10 分钟内有效，只能配对一台手机；拿到它的人可以操作你的 Grok Build，不要转发。")} /> }] : []),
              { value: "app", label: "App", content: <PairingCode qr={pairing.app} hint={t("在 QueryOne-Byok App 里扫码。10 分钟内有效，只能配对一台手机；拿到它的人可以操作你的 Grok Build，不要转发。")} /> },
            ]} />
          </div>
        </TitledCard>
      )}

      {status && <WebTunnelSection status={status} busy={busy} run={run} onStatus={setStatus} />}

      <TitledCard title={t("已配对设备")}>
        <div className={styles.cardBody}>
          {devices.length === 0 ? (
            <div className={styles.emptyState}>
              <span>{t("还没有已配对的手机。开启手机遥控后点击右上角「配对手机」扫码即可添加。")}</span>
            </div>
          ) : (
            <div className={styles.deviceList}>
              {devices.map((device) => (
                <div className={styles.deviceRow} key={device.id}>
                  <div className={styles.details}>
                    <strong>{device.name}</strong>
                    <small className={styles.tabular}>{new Date(device.paired_at_ms).toLocaleString()}</small>
                  </div>
                  <Button size="small" disabled={busy} onClick={() => void remove(device.id)}>{t("移除")}</Button>
                </div>
              ))}
            </div>
          )}
        </div>
      </TitledCard>

      {status && <RelayChoice status={status} busy={busy} onSave={saveRelay} />}

      <ConfirmDialog
        open={confirming}
        title={t("要开启手机遥控吗？")}
        busy={busy}
        cancelLabel={t("取消")}
        confirmLabel={t("开启")}
        onCancel={() => setConfirming(false)}
        onConfirm={() => void turn(true).then(() => setConfirming(false))}
      >
        {t("配对的手机可以让 Grok Build 在这台电脑上运行命令。QueryOne-Byok 接管 Grok Build 期间，Grok Build 自带的远程控制一直由 QueryOne-Byok 应答。")}
      </ConfirmDialog>
    </div>
  );

  return <PageContent title={t("手机遥控")} sections={[{ key: "remote", estimatedHeight: 960, content }]} />;
}

function WebTunnelSection({ status, busy, run, onStatus }: {
  status: RemoteStatus;
  busy: boolean;
  run: (action: () => Promise<void>) => Promise<void>;
  onStatus: (next: RemoteStatus) => void;
}) {
  const message = useMessage();
  const tunnel = status.web_tunnel;
  const serverUrl = tunnel.server_url || tunnel.public_url;
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [tempToken, setTempToken] = useState<string | null>(null);
  const [totpCode, setTotpCode] = useState("");
  const [copied, setCopied] = useState(false);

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

  const copyUrl = () => {
    if (!tunnel.url) return;
    void navigator.clipboard.writeText(tunnel.url).then(() => {
      setCopied(true);
      message(t("访问地址已复制"));
      window.setTimeout(() => setCopied(false), 1800);
    });
  };

  if (tunnel.bound) {
    const identity = tunnel.email || tunnel.machine_id;
    const initial = (identity.trim()[0] ?? "Q").toUpperCase();
    const stateText = status.enabled
      ? (tunnel.connected ? t("已连接") : t("连接中"))
      : t("已绑定，开启手机遥控后自动连接");
    return (
      <Card className={styles.boundCard}>
        <div className={styles.boundHeader}>
          <div className={styles.boundIdentity}>
            <div className={styles.avatar} aria-hidden="true">{initial}</div>
            <div className={styles.details}>
              <div className={styles.boundTitleRow}>
                <strong>{identity}</strong>
                <span className={styles.statusPill} data-tone={!status.enabled ? "ready" : tunnel.connected ? "ok" : "warn"}>
                  <span className={styles.dot} aria-hidden="true" />
                  {stateText}
                </span>
              </div>
              <small>{t("QueryOne 浏览器中继账号 · {server}", { server: tunnel.server_url || tunnel.public_url })}</small>
            </div>
          </div>
          <Button size="small" disabled={busy} onClick={unbind}>{t("解绑")}</Button>
        </div>
        {tunnel.url && (
          <div className={styles.urlBar}>
            <div className={styles.urlMeta}>
              <span className={styles.urlLabel}>{t("固定访问地址")}</span>
              <code className={styles.urlValue}>{tunnel.url}</code>
            </div>
            <Button size="small" onClick={copyUrl}>
              <Icon icon={copied ? checkIcon : copyIcon} size="1em" />
              {copied ? t("已复制") : t("复制")}
            </Button>
          </div>
        )}
      </Card>
    );
  }

  return (
    <Card className={styles.authCard}>
      <div className={styles.authInner}>
        <div className={styles.authHeader}>
          <div className={styles.brandRow} aria-label="QueryOne api remote">
            <span className={styles.wordmark}>QueryOne</span>
            <span className={styles.wordmarkSuffix}>api</span>
            <span className={styles.brandBadge}>remote</span>
          </div>
          {tempToken && (
            <p className={styles.authSubtitle}>
              {t("请输入 QueryOne 两步验证码完成这台电脑的绑定。")}
            </p>
          )}
        </div>

        {tempToken ? (
          <form className={styles.authForm} onSubmit={submit2fa}>
            <FormField label={t("两步验证码")}>
              <TextInput
                className={`${styles.authInput} ${styles.totpInput}`}
                value={totpCode}
                placeholder="000000"
                autoComplete="one-time-code"
                inputMode="numeric"
                spellCheck={false}
                onChange={(e) => setTotpCode(e.target.value)}
              />
            </FormField>
            <div className={styles.authActions}>
              <Button className={styles.authSubmit} variant="primary" type="submit" disabled={busy || !totpCode.trim()}>
                {busy ? t("验证中…") : t("验证并绑定")}
              </Button>
              <Button className={styles.authBack} type="button" disabled={busy} onClick={() => setTempToken(null)}>
                {t("返回")}
              </Button>
            </div>
          </form>
        ) : (
          <form className={styles.authForm} onSubmit={submitLogin}>
            <FormField label={t("QueryOne 邮箱")}>
              <TextInput
                className={styles.authInput}
                type="email"
                value={email}
                placeholder="you@example.com"
                autoComplete="username"
                spellCheck={false}
                onChange={(e) => setEmail(e.target.value)}
              />
            </FormField>
            <FormField label={t("密码")}>
              <SecretTextInput
                className={styles.authInput}
                value={password}
                placeholder={t("输入账号密码")}
                autoComplete="current-password"
                onChange={(e) => setPassword(e.target.value)}
              />
            </FormField>

            <Button
              className={styles.authSubmit}
              variant="primary"
              type="submit"
              disabled={busy || !email.trim() || !password}
            >
              {busy ? t("登录中…") : t("登录并绑定")}
            </Button>
          </form>
        )}
      </div>
    </Card>
  );
}

type RelayMode = "custom" | "off";

const NO_RELAY: RelaySettings = { address: "", token: "" };

function modeOf(relay: RelaySettings): RelayMode {
  return relay.address ? "custom" : "off";
}

function RelayChoice({ status, busy, onSave }: { status: RemoteStatus; busy: boolean; onSave: (relay: RelaySettings) => Promise<void> }) {
  const saved = modeOf(status.relay);
  const [draft, setDraft] = useState<RelaySettings | null>(null);
  const mode = draft ? "custom" : saved;
  const choose = (next: string) => {
    if (next === "custom") return setDraft(saved === "custom" ? status.relay : NO_RELAY);
    setDraft(null);
    void onSave(NO_RELAY);
  };
  const notes: Record<RelayMode, string> = {
    custom: t("用你自己的 iroh 中继转发，它读不到对话内容。"),
    off: t("不用中继，App 只能和电脑在同一网络时使用。"),
  };
  const shown = draft ?? status.relay;
  return (
    <TitledCard title={t("App 中继")}>
      <div className={styles.cardBody}>
        <div className={styles.row}>
          <div className={styles.details}>
            <strong>{t("自定义 iroh 中继")}</strong>
            <small>{notes[mode]}{status.enabled ? t("关掉再打开手机遥控后生效。") : ""}</small>
          </div>
          <div className={styles.control}>
            <Select ariaLabel={t("App 中继")} value={mode} disabled={busy} onChange={choose} options={[
              { value: "off", label: t("关闭") },
              { value: "custom", label: t("自定义") },
            ]} />
          </div>
        </div>
        {mode === "custom" && (
          <form className={styles.relay} onSubmit={(event) => { event.preventDefault(); if (draft?.address.trim()) void onSave(draft).then(() => setDraft(null)); }}>
            <FormField label={t("中继地址")}>
              <TextInput value={shown.address} placeholder="https://relay.example.com" spellCheck={false} onChange={(event) => setDraft({ ...shown, address: event.target.value })} />
            </FormField>
            <FormField label={t("中继令牌")}>
              <SecretTextInput value={shown.token} autoComplete="off" onChange={(event) => setDraft({ ...shown, token: event.target.value })} />
            </FormField>
            <Button size="small" type="submit" disabled={busy || !draft?.address.trim()}>{t("保存")}</Button>
          </form>
        )}
      </div>
    </TitledCard>
  );
}

function PairingCode({ qr, hint }: { qr: PairingQr; hint: string }) {
  return (
    <div className={styles.pairing}>
      <div className={styles.qrFrame}>
        <img src={`data:image/svg+xml,${encodeURIComponent(qr.svg)}`} alt={t("配对二维码")} />
      </div>
      <small>{hint}</small>
    </div>
  );
}
