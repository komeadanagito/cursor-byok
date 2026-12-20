//! Main T3 Code workspace shell combining AppSidebar, WorkspaceHeader, ChatView, DiffPanel, and Overlays.
import { useEffect } from "react";

import { ChatView } from "~/components/chat/ChatView";
import { DiffPanel } from "~/components/diff/DiffPanel";
import { AppSidebar } from "~/components/layout/AppSidebar";
import { WorkspaceHeader } from "~/components/layout/WorkspaceHeader";
import { CommandPalette } from "~/components/overlays/CommandPalette";
import {
  AddProjectDialog,
  CheckpointDialogs,
  FilePreviewDialog,
  HandoffDialog,
  SettingsDialog,
} from "~/components/overlays/Dialogs";
import { GateScreen, ToastHost } from "~/components/overlays/GateAndToasts";
import { applyThemeToDom } from "~/lib/theme";
import { useRemoteStore } from "~/transport/store";

export function App() {
  const gate = useRemoteStore((s) => s.gate);
  const theme = useRemoteStore((s) => s.theme);
  const locale = useRemoteStore((s) => s.locale);
  const overview = useRemoteStore((s) => s.overview);
  const boot = useRemoteStore((s) => s.boot);

  // Update tab title with waiting-for-approval badge count
  useEffect(() => {
    const waiting =
      overview?.workspaces.reduce(
        (sum, ws) => sum + ws.chats.filter((c) => c.state === "waiting").length,
        0,
      ) ?? 0;
    document.title = waiting > 0 ? `(${waiting}) QueryOne Remote` : "QueryOne Remote";
  }, [overview]);

  // Boot WebSocket pairing & session on mount
  useEffect(() => {
    document.documentElement.lang = locale === "zh" ? "zh-CN" : "en";
    void boot();
  }, []);

  // Follow OS color-scheme changes while in "auto" mode
  useEffect(() => {
    const media = window.matchMedia("(prefers-color-scheme: dark)");
    const listener = () => {
      if (useRemoteStore.getState().theme === "auto") {
        const resolved = applyThemeToDom("auto");
        useRemoteStore.setState({ resolvedTheme: resolved });
      }
    };
    media.addEventListener("change", listener);
    return () => media.removeEventListener("change", listener);
  }, [theme]);

  // Global T3 Code keyboard shortcuts: ⌘K (Command Palette) & ⌘B (Toggle Sidebar)
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const mod = e.metaKey || e.ctrlKey;
      if (!mod) return;
      const key = e.key.toLowerCase();
      if (key === "k") {
        e.preventDefault();
        const st = useRemoteStore.getState();
        st.setCommandPaletteOpen(!st.commandPaletteOpen);
      } else if (key === "f" && !e.shiftKey) {
        const st = useRemoteStore.getState();
        if (st.place) {
          e.preventDefault();
          st.setThreadFindOpen(true);
        }
      } else if (key === "b" && !e.shiftKey) {
        e.preventDefault();
        const st = useRemoteStore.getState();
        st.setSidebarOpen(!st.sidebarOpen);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  return (
    <div className="flex h-dvh w-screen overflow-hidden bg-background text-foreground">
      {gate !== "ready" ? (
        <GateScreen />
      ) : (
        <>
          <AppSidebar />
          <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
            <WorkspaceHeader />
            <div className="flex min-h-0 min-w-0 flex-1 overflow-hidden">
              <ChatView />
              <DiffPanel />
            </div>
          </div>

          <CommandPalette />
          <AddProjectDialog />
          <HandoffDialog />
          <CheckpointDialogs />
          <FilePreviewDialog />
          <SettingsDialog />
        </>
      )}
      <ToastHost />
    </div>
  );
}
