//! Hosts the Rust remote client below the native window controls, with one-click phone QR pairing.
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState } from "react";
import { Link, useNavigate } from "react-router-dom";
import { api, type PairingLink, type RemoteStatus } from "../../shared/api";
import { Button } from "../../shared/ui/Button";
import { Icon } from "../../shared/ui/Icon";
import { chevronLeftIcon, qrCodeIcon } from "../../shared/ui/icons";
import { Modal } from "../../shared/ui/Modal";
import { useMessage } from "../../shared/ui/message";
import { AccessLink, Countdown } from "./AccessLink";
import { canPair, canPairLan } from "./remoteAccess";
import { connectWorkspaceTools } from "./workspaceTools";
import styles from "./AgentPage.module.scss";

export function AgentPage() {
  const frame = useRef<HTMLIFrameElement>(null);
  const message = useMessage();
  const navigate = useNavigate();

  const [qrOpen, setQrOpen] = useState(false);
  const [qrBusy, setQrBusy] = useState(false);
  const [qrStatus, setQrStatus] = useState<RemoteStatus | null>(null);
  const [pairing, setPairing] = useState<PairingLink | null>(null);
  const [qrError, setQrError] = useState<string | null>(null);

  useEffect(() => {
    const host = frame.current;
    if (!host) return;
    const receive = async (event: Event) => {
      if (event.target !== host || !("detail" in event) || typeof event.detail !== "function") return;
      const requester = host.contentDocument;
      if (!requester) return;
      try {
        const path = "__TAURI_INTERNALS__" in window
          ? await invoke<string | null>("choose_agent_folder")
          : window.prompt(t("输入项目文件夹的绝对路径"));
        if (path && host.isConnected && host.contentDocument === requester) event.detail(path);
      } catch (error) {
        message(String(error));
      }
    };
    host.addEventListener("choose-project", receive);
    const disconnect = "__TAURI_INTERNALS__" in window ? connectWorkspaceTools(host, message) : null;
    return () => {
      host.removeEventListener("choose-project", receive);
      disconnect?.();
    };
  }, [message]);

  const [lan, setLan] = useState(false);
  const loadQrPairing = async (local = false) => {
    setLan(local);
    setQrBusy(true);
    setQrError(null);
    try {
      const status = await api.remote();
      setQrStatus(status);
      if (local ? canPairLan(status) : canPair(status)) {
        const link = await (local ? api.pairLan() : api.pairRemote());
        setPairing(link);
      } else {
        setPairing(null);
      }
    } catch (error) {
      setPairing(null);
      setQrError(error instanceof Error ? error.message : String(error));
    } finally {
      setQrBusy(false);
    }
  };

  const openQr = () => {
    setQrOpen(true);
    void loadQrPairing();
  };

  const closeQr = () => {
    setQrOpen(false);
    setPairing(null);
    setQrError(null);
  };

  const qrReady = Boolean(pairing?.web);
  const needsSetup = Boolean(qrStatus && !qrReady && !canPair(qrStatus));

  return <>
    <div className={styles.controls}>
      <Link to="/remote" replace className={styles.back} title={t("手机遥控")}>
        <Icon icon={chevronLeftIcon} size="1.3em" />{t("返回")}
      </Link>
      <button
        type="button"
        className={styles.qrBtn}
        title={t("手机扫码配对")}
        aria-label={t("手机扫码配对")}
        onClick={openQr}
      >
        <Icon icon={qrCodeIcon} size="1.15em" />
      </button>
    </div>
    <iframe ref={frame} className={styles.workspace} title={t("Agent 工作区")}
      src={`/__byok-api__/api/remote/agent/index.html?lang=${document.documentElement.lang}`} />
    <Modal
      open={qrOpen}
      compact
      busy={qrBusy}
      title={t("手机扫码配对")}
      closeLabel={t("关闭")}
      onClose={closeQr}
      onSubmit={needsSetup ? () => { closeQr(); navigate("/remote"); } : undefined}
      submitLabel={needsSetup ? t("前往手机遥控设置") : undefined}
      secondaryAction={qrReady ? (
        <Button disabled={qrBusy} onClick={() => void loadQrPairing(lan)}>{t("刷新二维码")}</Button>
      ) : undefined}
    >
      <div className={styles.qrModal}>
        {qrBusy && !pairing ? (
          <p className={styles.qrHint}>{t("正在生成配对二维码…")}</p>
        ) : qrReady && pairing ? (
          <>
            <img
              className={styles.qrImage}
              src={`data:image/svg+xml,${encodeURIComponent(pairing.web.svg)}`}
              alt={t("配对二维码")}
            />
            <div className={styles.qrMeta}>
              <strong>{lan ? t("请用手机浏览器扫码") : t("用手机 App 扫码即可连接")}</strong>
              <small><Countdown deadline={pairing.expires_at_ms} /></small>
            </div>
            <p className={styles.qrHint}>
              {t("链接只能使用一次，持有者可直接操作这台电脑上的代理，请勿转发。")}
            </p>
            <div className={styles.qrActions}>
              <AccessLink value={pairing.web.link} label={t("复制配对链接")} />
            </div>
          </>
        ) : qrError ? (
          <p className={styles.qrError} role="alert">{qrError}</p>
        ) : needsSetup && !qrStatus?.enabled ? (
          <p className={styles.qrHint}>{t("请先在「手机遥控」开启遥控。")}</p>
        ) : null}
        {canPairLan(qrStatus) && (!lan || !qrReady) && <>
          <Button disabled={qrBusy} onClick={() => void loadQrPairing(true)}>
            <Icon icon={qrCodeIcon} size="1.2em" />{t("局域网配对")}
          </Button>
          <p className={styles.qrHint}>{t("同一 Wi-Fi 下用手机浏览器扫码，无需登录。HTTP 未加密，仅限可信网络。关闭手机遥控即可停止。")}</p>
        </>}
      </div>
    </Modal>
  </>;
}
