//! Unified Zed and Delta native Agent takeover page backed by the shared BYOK model workspace.
import { useState } from "react";
import { appStore, useAppStore } from "../../shared/store/appStore";
import { Icon } from "../../shared/ui/Icon";
import { informationOutlineIcon } from "../../shared/ui/icons";
import { useMessage } from "../../shared/ui/message";
import { CliStatusBar } from "../agents/CliStatusBar";
import cliStyles from "../agents/CliStatusBar.module.scss";
import styles from "./CursorSettings.module.scss";
import { DeltaGuideModal } from "./DeltaGuideModal";
import { ModelWorkspace } from "./ModelWorkspace";

export function ZedSettingsPage() {
  const { zedHarness, zedBusy } = useAppStore();
  const message = useMessage();
  const [guideOpen, setGuideOpen] = useState(false);

  const zedTakenOver = Boolean(zedHarness?.enabled);
  const takeoverLabel = zedTakenOver ? t("关闭接管 Zed / Delta") : t("开启接管 Zed / Delta");
  const gatewayUrl = zedHarness?.gateway_url ?? "";
  const apiKey = zedHarness?.api_key ?? "";

  const toggleTakeover = async (enabled: boolean) => {
    const next = await appStore.updateZedHarness({ enabled });
    if (next) {
      message(next.enabled ? t("已开启 Zed / Delta 原生 Agent 接管") : t("已关闭接管并恢复 Zed 默认配置"));
    }
  };

  return (
    <ModelWorkspace
      sectionKey="zed-settings"
      title="Zed / Delta"
      takenOver={zedTakenOver}
      takeoverLabel={takeoverLabel}
      busy={zedBusy}
      statusBars={
        <div className={styles.statusBars}>
          <CliStatusBar toolId="zed" label="Zed" />
          <CliStatusBar
            toolId="delta"
            label="Delta"
            extraActions={
              <button
                type="button"
                className={cliStyles.checkBtn}
                aria-haspopup="dialog"
                aria-expanded={guideOpen}
                onClick={() => setGuideOpen(true)}
              >
                <Icon icon={informationOutlineIcon} size="0.95em" />
                {t("配置教程")}
              </button>
            }
          />
        </div>
      }
      statusBarRows={2}
      emptyTitle={t("还没有可供 Zed / Delta 使用的模型")}
      emptyDescription={t("添加模型配置或在插件配置中登录账号后，即可在 Zed 与 Delta 原生 Agent 中直接使用。")}
      onToggleTakeover={(enabled) => {
        void toggleTakeover(enabled);
      }}
      extraDialogs={
        <DeltaGuideModal
          open={guideOpen}
          gatewayUrl={gatewayUrl}
          apiKey={apiKey}
          busy={zedBusy}
          onClose={() => setGuideOpen(false)}
        />
      }
    />
  );
}
