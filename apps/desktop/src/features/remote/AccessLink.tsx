//! Copies one access link and reveals only that value if the clipboard rejects it.
import { useEffect, useState } from "react";
import { api } from "../../shared/api";
import { Button } from "../../shared/ui/Button";
import { TextInput } from "../../shared/ui/FormControls";
import { Icon } from "../../shared/ui/Icon";
import { checkIcon, copyIcon } from "../../shared/ui/icons";
import { secondsLeft } from "./remoteAccess";
import styles from "./RemoteControlPage.module.scss";

export function AccessLink({ value, label }: { value: string; label: string }) {
  const [copied, setCopied] = useState(false);
  const [manual, setManual] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(false), 1800);
    return () => clearTimeout(timer);
  }, [copied]);

  // T3 Code PairingLinkListRow keeps the failed value available for a manual copy.
  const copy = async () => {
    try {
      if ("__TAURI_INTERNALS__" in window) await api.copyCursorText(value);
      else await navigator.clipboard.writeText(value);
      setManual(false);
      setCopied(true);
    } catch {
      setCopied(false);
      setManual(true);
    }
  };

  return <>
    <Button onClick={() => void copy()} disabled={copied}>
      <Icon icon={copied ? checkIcon : copyIcon} size="1.1em" />
      {copied ? t("已复制") : label}
    </Button>
    {manual && <label className={styles.manualCopy}>
      {t("剪贴板不可用，请手动复制")}
      <TextInput autoFocus value={value} readOnly onFocus={event => event.currentTarget.select()} />
    </label>}
  </>;
}

export function Countdown({ deadline, retry = false }: { deadline: number; retry?: boolean }) {
  const [now, setNow] = useState(Date.now);
  const seconds = secondsLeft(deadline, now);
  useEffect(() => {
    if (seconds === 0) return;
    const tick = window.setTimeout(() => setNow(Date.now()), Math.min(1000, Math.max(0, deadline - Date.now())));
    return () => clearTimeout(tick);
  }, [seconds, deadline]);
  if (retry) return seconds ? t("{seconds} 秒后重试", { seconds }) : t("正在重试");
  const time = `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
  return t("{time} 后过期", { time });
}
