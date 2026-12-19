//! Hosts the Rust remote client below the native window controls.
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef } from "react";
import { useNavigate } from "react-router-dom";
import { useMessage } from "../../shared/ui/message";
import styles from "./AgentPage.module.scss";

export function AgentPage() {
  const frame = useRef<HTMLIFrameElement>(null);
  const navigate = useNavigate();
  const message = useMessage();
  useEffect(() => {
    const receive = async (event: MessageEvent) => {
      const client = frame.current?.contentWindow;
      if (!client || event.source !== client || event.origin !== location.origin) return;
      if (event.data === "exit-agent") navigate("/remote", { replace: true });
      if (event.data !== "choose-project") return;
      try {
        const path = "__TAURI_INTERNALS__" in window
          ? await invoke<string | null>("choose_agent_folder")
          : window.prompt(t("输入项目文件夹的绝对路径"));
        if (path) client.postMessage({ project: path }, location.origin);
      } catch (error) {
        message(String(error));
      }
    };
    window.addEventListener("message", receive);
    return () => window.removeEventListener("message", receive);
  }, [navigate, message]);

  return <iframe ref={frame} className={styles.workspace} title={t("Agent 工作区")}
    src={`/__byok-api__/api/remote/agent/index.html?lang=${document.documentElement.lang}`} />;
}
