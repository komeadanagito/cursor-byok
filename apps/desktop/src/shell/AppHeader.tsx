import { useEffect, useState } from "react";
import { currentAppVersion } from "../shared/native/appLifecycle";
import type { DesktopPlatform } from "../shared/native/platform";
import { WindowControls } from "./WindowControls";
import { MacTrafficLights } from "./MacTrafficLights";
import styles from "./AppHeader.module.scss";

type AppHeaderProps = {
  platform: DesktopPlatform;
  nativeDesktop: boolean;
};

export function AppHeader({ platform, nativeDesktop }: AppHeaderProps) {
  const showMacTrafficLights = !nativeDesktop && platform === "macos";
  const showNativeUi = nativeDesktop && platform !== "macos";
  const [version, setVersion] = useState("…");

  useEffect(() => {
    let disposed = false;
    void currentAppVersion().then((next) => {
      if (!disposed) setVersion(next);
    });
    return () => { disposed = true; };
  }, []);

  return <header className={styles.root}>
    <div className={styles.dragLayer} data-tauri-drag-region aria-hidden="true" />
    <div className={styles.uiLayer}>
      {showMacTrafficLights && <MacTrafficLights />}
      {showNativeUi && <>
        <div className={styles.identity} aria-label="QueryOne-Byok">
          <svg className={styles.brandIcon} viewBox="0 0 32 32" aria-hidden="true">
            <rect width="32" height="32" rx="8" fill="#141923" />
            <text
              x="16"
              y="22.5"
              textAnchor="middle"
              fill="#ffffff"
              fontFamily="Georgia, 'Times New Roman', serif"
              fontSize="20"
              fontStyle="italic"
              fontWeight="700"
            >
              Q
            </text>
          </svg>
          <span className={styles.wordmarkGroup}>
            <span className={styles.wordmark}>QueryOne</span>
            <span className={styles.wordmarkSuffix}>Byok</span>
          </span>
          <span className={styles.version}>{`v${version}`}</span>
        </div>
        <WindowControls />
      </>}
    </div>
  </header>;
}
