//! Hosts the Rust remote client below the native window controls.
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef } from "react";
import { Link } from "react-router-dom";
import { Icon } from "../../shared/ui/Icon";
import { chevronLeftIcon } from "../../shared/ui/icons";
import { useMessage } from "../../shared/ui/message";
import styles from "./AgentPage.module.scss";

export function AgentPage() {
  const frame = useRef<HTMLIFrameElement>(null);
  const message = useMessage();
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
    return () => host.removeEventListener("choose-project", receive);
  }, [message]);

  return <>
    <Link to="/remote" replace className={styles.back} title={t("手机遥控")}>
      <Icon icon={chevronLeftIcon} size="1.3em" />{t("返回")}
    </Link>
    <iframe ref={frame} className={styles.workspace} title={t("Agent 工作区")}
      src={`/__byok-api__/api/remote/agent/index.html?lang=${document.documentElement.lang}`} />
  </>;
}
