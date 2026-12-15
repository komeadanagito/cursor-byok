import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { IconifyIcon } from "@iconify/react/offline";
import KeepAliveRouteOutlet from "keepalive-for-react-router";
import { NavLink, useLocation, useNavigate } from "react-router-dom";
import antigravityIconUrl from "../shared/assets/icons/antigravity.svg";
import cursorIconUrl from "../shared/assets/icons/cursor.svg";
import { api } from "../shared/api";
import { PageLayout } from "./layout/PageLayout";
import { Card } from "../shared/ui/Card";
import { ConfirmDialog } from "../shared/ui/ConfirmDialog";
import controls from "../shared/ui/Controls.module.scss";
import { Icon } from "../shared/ui/Icon";
import { TooltipTrigger } from "../shared/ui/TooltipTrigger";
import { ErrorBoundary } from "../shared/ui/ErrorBoundary";
import { claudeIcon, flatColorAboutIcon, flatColorAreaChartIcon, flatColorCrystalOscillatorIcon, flatColorSalesPerformanceIcon, flatColorSettingsIcon, flatColorSmartphoneIcon, openAiIcon, refreshIcon, zedIcon } from "../shared/ui/icons";
import { useMessage } from "../shared/ui/message";
import { VirtualList } from "../shared/virtual/VirtualList";
import { appStore, useAppStore } from "../shared/store/appStore";
import { updateStore, useUpdateStore } from "../shared/store/updateStore";
import { currentAppVersion } from "../shared/native/appLifecycle";
import { workspaceExtensionNeedsAttention } from "../features/models/workspaceExtension";
import styles from "./AppLayout.module.scss";
import { PageActionsTarget } from "./PageActions";

type MenuItem =
  | { kind: "page"; path: string; label: string; icon: IconifyIcon | string }
  | { kind: "external"; id: string; label: string; icon: IconifyIcon | string }
  | { kind: "group"; label: string };

const keptAlivePages = ["/", "/calls", "/remote", "/settings", "/harness/cursor", "/harness/zed", "/harness/claude", "/harness/codex", "/harness/antigravity", "/plugins"];
const tutorialReadStorageKey = "cursor-byok:tutorial-read";
const tutorialUrl = "https://wcnyg8nymgmy.feishu.cn/docx/LSDydURQroJhpFxpgLcczfaNnBb?from=from_copylink";

export function AppLayout() {
  const { busy, cursorHarness, zedHarness, workspaceExtension } = useAppStore();
  const pluginsNeedAttention = workspaceExtensionNeedsAttention(workspaceExtension);
  const { availableVersion, releaseUrl, canInstallInApp, dismissedVersion } = useUpdateStore();
  const message = useMessage();
  const location = useLocation();
  const navigate = useNavigate();
  const [currentVersion, setCurrentVersion] = useState("");
  const [leftActionTarget, setLeftActionTarget] = useState<HTMLDivElement | null>(null);
  const [rightActionTarget, setRightActionTarget] = useState<HTMLDivElement | null>(null);
  const [confirmTutorial, setConfirmTutorial] = useState(false);

  useEffect(() => {
    let disposed = false;
    void currentAppVersion().then((version) => {
      if (!disposed) setCurrentVersion(version);
    });
    return () => { disposed = true; };
  }, []);
  const navRef = useRef<HTMLElement>(null);
  const [navIndicator, setNavIndicator] = useState({ x: 0, y: 0, width: 0, height: 0, ready: false });

  useLayoutEffect(() => {
    const nav = navRef.current;
    if (!nav) return;
    const measure = () => {
      const active = nav.querySelector<HTMLElement>('a[aria-current="page"]');
      if (!active) {
        setNavIndicator((current) => (current.ready ? { ...current, ready: false } : current));
        return;
      }
      const navRect = nav.getBoundingClientRect();
      const activeRect = active.getBoundingClientRect();
      const x = activeRect.left - navRect.left;
      const y = activeRect.top - navRect.top;
      const width = activeRect.width;
      const height = activeRect.height;
      setNavIndicator((current) =>
        current.ready &&
        current.x === x &&
        current.y === y &&
        current.width === width &&
        current.height === height
          ? current
          : { x, y, width, height, ready: true },
      );
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(nav);
    nav.addEventListener("scroll", measure, { capture: true, passive: true });
    return () => {
      observer.disconnect();
      nav.removeEventListener("scroll", measure, { capture: true });
    };
  }, [location.pathname, cursorHarness?.settings_applied, zedHarness?.enabled, availableVersion, pluginsNeedAttention]);
  const [tutorialRead, setTutorialRead] = useState(() => {
    try {
      return localStorage.getItem(tutorialReadStorageKey) === "true";
    } catch {
      return false;
    }
  });
  const menuItems: MenuItem[] = [
    { kind: "page", path: "/", label: t("数据概览"), icon: flatColorAreaChartIcon },
    { kind: "page", path: "/calls", label: t("调用详细"), icon: flatColorSalesPerformanceIcon },
    { kind: "group", label: t("模型配置") },
    { kind: "page", path: "/harness/cursor", label: "Grok Build", icon: cursorIconUrl },
    { kind: "page", path: "/harness/zed", label: "Zed / Delta", icon: zedIcon },
    { kind: "page", path: "/harness/claude", label: "Claude Code", icon: claudeIcon },
    { kind: "page", path: "/harness/codex", label: "Codex", icon: openAiIcon },
    { kind: "page", path: "/harness/antigravity", label: "Antigravity", icon: antigravityIconUrl },
    { kind: "group", label: t("设置") },
    { kind: "page", path: "/remote", label: t("手机遥控"), icon: flatColorSmartphoneIcon },
    { kind: "page", path: "/plugins", label: t("插件配置"), icon: flatColorCrystalOscillatorIcon },
    { kind: "page", path: "/settings", label: t("系统设置"), icon: flatColorSettingsIcon },
    { kind: "external", id: "tutorial", label: t("使用教程"), icon: flatColorAboutIcon },
  ];

  const openTutorial = useCallback(() => {
    setConfirmTutorial(false);
    void api.openExternalUrl(tutorialUrl)
      .then(() => {
        setTutorialRead(true);
        try {
          localStorage.setItem(tutorialReadStorageKey, "true");
        } catch {
          // Read state remains valid for the current session when storage is unavailable.
        }
      })
      .catch((cause) => message(cause instanceof Error ? cause.message : String(cause)));
  }, [message]);

  const showUpdateReminder = Boolean(availableVersion && dismissedVersion !== availableVersion);

  const handleConfirmUpdateReminder = useCallback(() => {
    updateStore.dismissReminder();
    if (canInstallInApp) {
      navigate("/settings");
      return;
    }
    if (releaseUrl) {
      void api.openExternalUrl(releaseUrl)
        .catch((cause) => message(cause instanceof Error ? cause.message : String(cause)));
    }
  }, [canInstallInApp, message, navigate, releaseUrl]);

  return <PageLayout className={styles.root}>
    <Card as="aside" className={styles.menuCard}>
      <nav ref={navRef} className={styles.navigation} aria-label={t("主菜单")}>
        <span
          className={styles.navIndicator}
          aria-hidden="true"
          style={{
            opacity: navIndicator.ready ? 1 : 0,
            width: `${navIndicator.width}px`,
            height: `${navIndicator.height}px`,
            transform: `translate3d(${navIndicator.x}px, ${navIndicator.y}px, 0)`,
          }}
        />
        <VirtualList
          items={menuItems}
          itemKey={(item) => item.kind === "group" ? `group-${item.label}` : item.kind === "external" ? `external-${item.id}` : item.path}
          estimatedItemHeight={36}
          itemGap={3}
          className={`${styles.navigationList} scroll-shadow-bottom`}
        >
          {(item) => item.kind === "group"
          ? <div className={styles.navigationGroup} key={`group-${item.label}`}>{item.label}</div>
          : item.kind === "external"
          ? <div className={styles.navigationRow} key={item.id}>
            <button
              type="button"
              aria-label={`${item.label}${tutorialRead ? "" : `，${t("未读")}`}`}
              onClick={() => setConfirmTutorial(true)}
            >
              {typeof item.icon === "string"
                ? <Icon src={item.icon} size="1.3em" />
                : <Icon icon={item.icon} size="1.3em" />}
              <span>{item.label}</span>
              {!tutorialRead && <span className={styles.menuIndicatorDot} aria-hidden="true" />}
            </button>
          </div>
          : <div className={styles.navigationRow} key={item.path}>
            <NavLink to={item.path} end={item.path === "/"}>
              {typeof item.icon === "string"
                ? <Icon src={item.icon} size="1.3em" />
                : <Icon icon={item.icon} size="1.3em" />}
              <span>{item.label}</span>
              {item.path === "/harness/cursor" && cursorHarness && <span
                className={styles.menuStatusTag}
                data-taken={cursorHarness.settings_applied || undefined}
              >
                {cursorHarness.settings_applied ? t("已接管") : t("未接管")}
              </span>}
              {item.path === "/harness/zed" && zedHarness && <span
                className={styles.menuStatusTag}
                data-taken={zedHarness.enabled || undefined}
              >
                {zedHarness.enabled ? t("已接管") : t("未接管")}
              </span>}
              {item.path === "/settings" && availableVersion && <span className={styles.menuIndicatorDot} aria-hidden="true" />}
              {item.path === "/plugins" && pluginsNeedAttention && <span className={styles.menuIndicatorDot} aria-hidden="true" />}
            </NavLink>
          </div>}
        </VirtualList>
      </nav>
    </Card>
    <ConfirmDialog
      id="open-tutorial-dialog"
      open={confirmTutorial}
      title={t("打开使用教程？")}
      cancelLabel={t("取消")}
      confirmLabel={t("打开教程")}
      onCancel={() => setConfirmTutorial(false)}
      onConfirm={openTutorial}
    >
      <p>{t("将在系统浏览器中打开使用教程，是否继续？")}</p>
    </ConfirmDialog>
    <ConfirmDialog
      id="app-update-reminder-dialog"
      open={showUpdateReminder}
      title={t("发现新版本 v{version}", { version: availableVersion ?? "" })}
      cancelLabel={t("稍后提醒")}
      confirmLabel={canInstallInApp ? t("前往更新") : t("前往下载")}
      onCancel={() => updateStore.dismissReminder()}
      onConfirm={handleConfirmUpdateReminder}
    >
      <p>
        {currentVersion
          ? t("当前版本 v{current}，最新版本 v{latest}。应用不会自动下载安装包，请按需手动更新。", {
            current: currentVersion,
            latest: availableVersion ?? "",
          })
          : t("最新版本 v{latest} 已发布。应用不会自动下载安装包，请按需手动更新。", {
            latest: availableVersion ?? "",
          })}
      </p>
    </ConfirmDialog>
    <main className={styles.content}>
      <div className={styles.actionRegion}>
        <Card className={styles.actions}>
          <div ref={setLeftActionTarget} className={styles.pageActions} />
          {location.pathname !== "/" && <TooltipTrigger label={t("刷新")}><button className={controls.iconButton} aria-label={t("刷新")} disabled={busy} onClick={() => {
            window.dispatchEvent(new CustomEvent("byok:refresh"));
            void appStore.refresh();
          }}>
            <Icon className={busy ? controls.spin : ""} icon={refreshIcon} size="1.1em" />
          </button></TooltipTrigger>}
          <div ref={setRightActionTarget} className={styles.pageActions} />
        </Card>
      </div>
      <PageActionsTarget.Provider value={{ left: leftActionTarget, right: rightActionTarget }}>
        <ErrorBoundary resetKey={location.pathname}>
          <KeepAliveRouteOutlet
            activeCacheKey={location.pathname}
            include={keptAlivePages}
            max={keptAlivePages.length}
            enableActivity
            containerClassName={styles.keepAliveContainer}
            cacheNodeClassName={styles.keepAlivePage}
          />
        </ErrorBoundary>
      </PageActionsTarget.Provider>
    </main>
  </PageLayout>;
}
