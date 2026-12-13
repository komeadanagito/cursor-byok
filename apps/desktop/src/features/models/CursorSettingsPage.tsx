//! Grok Build takeover settings page backed by the shared BYOK model workspace.
import { useEffect, useState } from "react";
import { api } from "../../shared/api";
import { appStore, useAppStore } from "../../shared/store/appStore";
import { ConfirmDialog } from "../../shared/ui/ConfirmDialog";
import { useMessage } from "../../shared/ui/message";
import { CliStatusBar } from "../agents/CliStatusBar";
import { CursorCaGate, CursorCaProvider } from "./CursorGates";
import styles from "./CursorSettings.module.scss";
import { ModelWorkspace } from "./ModelWorkspace";

export function CursorSettingsPage() {
  const { cursorHarness, cursorBusy } = useAppStore();
  const message = useMessage();
  const [caCommand, setCaCommand] = useState<string | null>(null);
  const [waitingForCaRefresh, setWaitingForCaRefresh] = useState(false);
  const [confirmDisableTakeover, setConfirmDisableTakeover] = useState(false);

  const caReady = cursorHarness?.ca === "ready";
  const cursorTakenOver = cursorHarness?.settings_applied ?? false;
  const takeoverLabel = cursorTakenOver ? t("关闭接管 Grok Build") : t("开启接管 Grok Build");

  useEffect(() => {
    if (caCommand) {
      void api.copyCursorText(caCommand).catch((cause) => message(cause instanceof Error ? cause.message : String(cause)));
    }
  }, [caCommand, message]);

  const initializeCa = async () => {
    const status = await appStore.initializeCursorCa();
    if (status?.ca === "untrusted" && status.ca_install_command) setCaCommand(status.ca_install_command);
  };

  const refreshCa = async () => {
    await appStore.refresh();
    if (appStore.getSnapshot().cursorHarness?.ca !== "ready") setWaitingForCaRefresh(false);
  };

  const openCaTerminal = () => {
    if (caCommand) void api.openCursorCaInstallTerminal(caCommand).catch((cause) => message(cause instanceof Error ? cause.message : String(cause)));
    setCaCommand(null);
    setWaitingForCaRefresh(true);
  };

  return (
    <ModelWorkspace
      sectionKey="cursor-settings"
      title="Grok Build"
      takenOver={cursorTakenOver}
      takeoverLabel={takeoverLabel}
      takeoverDisabled={cursorBusy || (!cursorTakenOver && !caReady)}
      addDisabled={!caReady || cursorBusy}
      addTooltip={caReady ? t("添加模型") : t("请先初始化 CA")}
      busy={cursorBusy}
      statusBars={<CliStatusBar toolId="cursor" label="Grok Build" />}
      emptyTitle={t("还没有可供 Grok Build 使用的模型")}
      emptyDescription={t("Grok Build 接管已生效；添加模型配置后即可使用 BYOK 模型。")}
      onToggleTakeover={(enabled) => {
        if (enabled) void appStore.setCursorEnabled(true);
        else setConfirmDisableTakeover(true);
      }}
      wrapContent={(inner) => (
        <CursorCaProvider>
          <CursorCaGate
            busy={cursorBusy}
            waitingForRefresh={waitingForCaRefresh}
            onInitialize={() => void initializeCa()}
            onRefresh={() => void refreshCa()}
          >
            {inner}
          </CursorCaGate>
        </CursorCaProvider>
      )}
      extraDialogs={
        <>
          <ConfirmDialog
            open={confirmDisableTakeover}
            title={t("关闭接管 Grok Build？")}
            cancelLabel={t("取消")}
            confirmLabel={t("关闭接管")}
            onCancel={() => setConfirmDisableTakeover(false)}
            onConfirm={() => {
              setConfirmDisableTakeover(false);
              void appStore.setCursorEnabled(false);
            }}
          >
            <p>{t("关闭后将移除 Grok Build 本地代理配置。如果你需要登陆官方账号，通常不需要关闭操作，推荐直接登陆你的账号即可(byok模型与官方账号的模型已支持无缝衔接)，是否继续关闭并清理代理？")}</p>
          </ConfirmDialog>
          <ConfirmDialog open={caCommand !== null} title={t("安装本地 CA")} cancelLabel={t("关闭")} confirmLabel={t("打开终端")} onCancel={() => setCaCommand(null)} onConfirm={openCaTerminal}>
            <div className={styles.editor}><strong>{t("需要授权安装证书")}</strong><span>{t("安装命令已自动复制。点击“打开终端”，将命令粘贴到终端中执行，并按提示输入密码。")}</span><pre className={styles.command}>{caCommand}</pre></div>
          </ConfirmDialog>
        </>
      }
    />
  );
}
