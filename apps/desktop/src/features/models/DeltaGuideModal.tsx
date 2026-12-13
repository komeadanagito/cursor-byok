//! QueryOne-styled popup setup card for binding Delta's native Agent to the local gateway.
import { useEffect, useId, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { api } from "../../shared/api";
import { appStore } from "../../shared/store/appStore";
import controls from "../../shared/ui/Controls.module.scss";
import { Icon } from "../../shared/ui/Icon";
import deltaIconUrl from "../../shared/assets/icons/delta.png";
import {
  checkIcon,
  copyIcon,
  eyeIcon,
  eyeOffIcon,
  windowCloseIcon,
} from "../../shared/ui/icons";
import { useMessage } from "../../shared/ui/message";
import styles from "./DeltaGuideModal.module.scss";

export interface DeltaGuideModalProps {
  open: boolean;
  gatewayUrl: string;
  apiKey: string;
  busy: boolean;
  onClose: () => void;
}

const FOCUSABLE_SELECTOR = [
  "a[href]",
  "button:not([disabled])",
  "input:not([disabled])",
  "[tabindex]:not([tabindex='-1'])",
].join(",");

function maskApiKey(key: string): string {
  if (!key) return "";
  if (key.length <= 10) return "••••••••••";
  return `${key.slice(0, 6)}${"•".repeat(12)}${key.slice(-4)}`;
}

export function DeltaGuideModal({
  open,
  gatewayUrl,
  apiKey,
  busy,
  onClose,
}: DeltaGuideModalProps) {
  const message = useMessage();
  const dialogRef = useRef<HTMLDivElement>(null);
  const closeRef = useRef(onClose);
  const titleId = useId();
  const subtitleId = useId();
  const [copiedField, setCopiedField] = useState<string | null>(null);
  const [revealKey, setRevealKey] = useState(false);

  closeRef.current = onClose;

  useEffect(() => {
    if (!open) {
      setRevealKey(false);
      setCopiedField(null);
      return;
    }
    const previous = document.activeElement as HTMLElement | null;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        closeRef.current();
        return;
      }
      if (event.key !== "Tab" || event.defaultPrevented || !dialogRef.current) return;
      const focusable = [...dialogRef.current.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR)]
        .filter((el) => el.getClientRects().length > 0);
      if (!focusable.length) {
        event.preventDefault();
        dialogRef.current.focus();
        return;
      }
      const first = focusable[0];
      const last = focusable.at(-1)!;
      const active = document.activeElement;
      if (event.shiftKey && (active === first || !dialogRef.current.contains(active))) {
        event.preventDefault();
        last.focus();
      } else if (!event.shiftKey && (active === last || !dialogRef.current.contains(active))) {
        event.preventDefault();
        first.focus();
      }
    };
    document.addEventListener("keydown", onKeyDown);
    const frame = requestAnimationFrame(() => {
      const root = dialogRef.current;
      if (!root) return;
      const first = root.querySelector<HTMLElement>(FOCUSABLE_SELECTOR);
      (first ?? root).focus();
    });
    return () => {
      cancelAnimationFrame(frame);
      document.removeEventListener("keydown", onKeyDown);
      if (previous && document.contains(previous)) previous.focus();
    };
  }, [open]);

  if (!open) return null;

  const markCopied = (field: string, label: string) => {
    setCopiedField(field);
    message(t("已复制 {label}", { label }));
    window.setTimeout(() => {
      setCopiedField((current) => (current === field ? null : current));
    }, 1_600);
  };

  const copyValue = async (field: string, value: string, label: string) => {
    try {
      await api.copyCursorText(value);
      markCopied(field, label);
    } catch (cause) {
      message(cause instanceof Error ? cause.message : String(cause));
    }
  };

  const copyApiKey = async () => {
    let keyToCopy = apiKey;
    if (!keyToCopy) {
      const next = await appStore.updateZedHarness({ enabled: true });
      keyToCopy = next?.api_key ?? "";
    }
    if (!keyToCopy) return;
    await copyValue("key", keyToCopy, "API Key");
  };

  const effectiveUrl = gatewayUrl || "http://127.0.0.1/byok/v1";

  return createPortal(
    <div
      className={styles.mask}
      onPointerDown={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div className={styles.dragLayer} data-tauri-drag-region aria-hidden="true" />
      <div
        ref={dialogRef}
        className={styles.dialog}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={subtitleId}
        tabIndex={-1}
      >
        <div className={styles.header}>
          <div className={styles.brandGroup}>
            <img className={styles.brandIcon} src={deltaIconUrl} alt="" aria-hidden="true" />
            <div className={styles.titleStack}>
              <h2 id={titleId}>{t("Delta 原生 Agent 接入教程")}</h2>
              <p id={subtitleId}>{t("仅需绑定一次本地网关，无需 ACP 直连共用下方全部直连与订阅模型")}</p>
            </div>
          </div>
          <button
            type="button"
            className={styles.closeBtn}
            aria-label={t("关闭")}
            onClick={onClose}
          >
            <Icon icon={windowCloseIcon} size="1.05em" />
          </button>
        </div>

        <div className={styles.body}>
          <div className={styles.stepsGrid}>
            <div className={styles.stepCard}>
              <div className={styles.stepTop}>
                <span className={styles.stepNum}>1</span>
                <strong>{t("打开设置")}</strong>
              </div>
              <p className={styles.stepDesc}>
                {t("在 Delta 按")} <kbd>Ctrl</kbd>+<kbd>,</kbd> {t("进入")} <span>LLM Providers</span>，{t("点击")} <span>Add Provider</span>
              </p>
            </div>

            <div className={styles.stepCard}>
              <div className={styles.stepTop}>
                <span className={styles.stepNum}>2</span>
                <strong>{t("填入下方参数")}</strong>
              </div>
              <p className={styles.stepDesc}>
                {t("复制下方 3 项连接信息填入，协议模式选择")} <span>OpenAI Responses</span>
              </p>
            </div>

            <div className={styles.stepCard}>
              <div className={styles.stepTop}>
                <span className={styles.stepNum}>3</span>
                <strong>{t("拉取并保存")}</strong>
              </div>
              <p className={styles.stepDesc}>
                {t("点击")} <span>Fetch Models</span> {t("自动同步模型，再点")} <span>Save Provider</span> {t("完成")}
              </p>
            </div>
          </div>

          <div className={styles.paramsSection}>
            <div className={styles.sectionHeader}>
              <span>{t("本地网关连接参数")}</span>
            </div>
            <div className={styles.paramsTable}>
              <div className={styles.paramRow}>
                <span className={styles.paramLabel}>Provider Name</span>
                <code className={styles.paramValue}>QueryOne</code>
                <div className={styles.paramActions}>
                  <button
                    type="button"
                    className={styles.copyBtn}
                    data-copied={copiedField === "name"}
                    onClick={() => void copyValue("name", "QueryOne", "Provider Name")}
                  >
                    <Icon icon={copiedField === "name" ? checkIcon : copyIcon} size="0.95em" />
                    {copiedField === "name" ? t("已复制") : t("复制")}
                  </button>
                </div>
              </div>

              <div className={styles.paramRow}>
                <span className={styles.paramLabel}>API Mode</span>
                <code className={styles.paramValue}>OpenAI Responses</code>
                <div className={styles.paramActions}>
                  <span className={styles.modePill}>{t("下拉选择")}</span>
                </div>
              </div>

              <div className={styles.paramRow}>
                <span className={styles.paramLabel}>API URL</span>
                <code className={styles.paramValue}>{effectiveUrl}</code>
                <div className={styles.paramActions}>
                  <button
                    type="button"
                    className={styles.copyBtn}
                    data-copied={copiedField === "url"}
                    disabled={!gatewayUrl}
                    onClick={() => gatewayUrl && void copyValue("url", gatewayUrl, "API URL")}
                  >
                    <Icon icon={copiedField === "url" ? checkIcon : copyIcon} size="0.95em" />
                    {copiedField === "url" ? t("已复制") : t("复制")}
                  </button>
                </div>
              </div>

              <div className={styles.paramRow}>
                <span className={styles.paramLabel}>API Key</span>
                <code className={styles.paramValue}>
                  {apiKey
                    ? revealKey
                      ? apiKey
                      : maskApiKey(apiKey)
                    : t("点击右侧自动生成并复制")}
                </code>
                <div className={styles.paramActions}>
                  {apiKey && (
                    <button
                      type="button"
                      className={styles.iconAction}
                      aria-label={revealKey ? t("隐藏密钥") : t("显示密钥")}
                      onClick={() => setRevealKey((v) => !v)}
                    >
                      <Icon icon={revealKey ? eyeOffIcon : eyeIcon} size="1em" />
                    </button>
                  )}
                  <button
                    type="button"
                    className={styles.copyBtn}
                    data-copied={copiedField === "key"}
                    disabled={busy}
                    onClick={() => void copyApiKey()}
                  >
                    <Icon icon={copiedField === "key" ? checkIcon : copyIcon} size="0.95em" />
                    {copiedField === "key" ? t("已复制") : t("复制")}
                  </button>
                </div>
              </div>
            </div>
          </div>
        </div>

        <div className={styles.footer}>
          <small>{t("绑定后与 Zed 实时共用同一模型池，后续增删模型点 Fetch Models 即可同步")}</small>
          <button type="button" className={controls.primary} onClick={onClose}>
            {t("知道了")}
          </button>
        </div>
      </div>
    </div>,
    document.body,
  );
}
