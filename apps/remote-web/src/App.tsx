//! Main workspace shell combining mobile directory/auth navigation and T3 Code workspace views.
import { useEffect } from "react";

import { ChatView } from "~/components/chat/ChatView";
import { DiffPanel } from "~/components/diff/DiffPanel";
import { AppSidebar } from "~/components/layout/AppSidebar";
import { WorkspaceTools } from "~/components/layout/WorkspaceTools";
import { WorkspaceHeader } from "~/components/layout/WorkspaceHeader";
import { MachineDirectory } from "~/components/mobile/MachineDirectory";
import { RelayConnectScreen } from "~/components/mobile/RelayConnectScreen";
import { CommandPalette } from "~/components/overlays/CommandPalette";
import {
  AddProjectDialog,
  CheckpointDialogs,
  FilePreviewDialog,
  HandoffDialog,
  SettingsDialog,
} from "~/components/overlays/Dialogs";
import { GateScreen, ToastHost } from "~/components/overlays/GateAndToasts";
import { Spinner } from "~/components/ui/primitives";
import { applyThemeToDom } from "~/lib/theme";
import { sideWorkspace } from "~/transport/link";
import { useMobileStore } from "~/transport/mobileStore";
import { useRemoteStore } from "~/transport/store";

export function App() {
  const side = sideWorkspace();
  const gate = useRemoteStore((s) => s.gate);
  const theme = useRemoteStore((s) => s.theme);
  const locale = useRemoteStore((s) => s.locale);
  const overview = useRemoteStore((s) => s.overview);
  const boot = useRemoteStore((s) => s.boot);

  const mobileMode = useMobileStore((s) => s.mobileMode);
  const mobileView = useMobileStore((s) => s.view);
  const initMobile = useMobileStore((s) => s.initMobile);

  // Update tab title with waiting-for-approval badge count
  useEffect(() => {
    const waiting =
      overview?.workspaces.reduce(
        (sum, ws) => sum + ws.chats.filter((c) => c.state === "waiting").length,
        0,
      ) ?? 0;
    document.title = waiting > 0 ? `(${waiting}) QueryOne Remote` : "QueryOne Remote";
  }, [overview]);

  // Boot either mobile directory flow or browser/desktop single-machine session on mount
  useEffect(() => {
    document.documentElement.lang = locale === "zh" ? "zh-CN" : "en";
    if (mobileMode) {
      void initMobile((target, sid) => void boot(target, sid));
    } else {
      void boot();
    }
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

  if (mobileMode && mobileView === "loading") {
    return (
      <div className="flex h-full w-full items-center justify-center bg-background text-foreground">
        <Spinner />
      </div>
    );
  }

  if (mobileMode && mobileView === "connect") {
    return (
      <>
        <RelayConnectScreen />
        <ToastHost />
      </>
    );
  }

  if (mobileMode && mobileView === "directory") {
    return (
      <>
        <MachineDirectory />
        <ToastHost />
      </>
    );
  }

  return (
    <div className="flex h-full w-full overflow-hidden bg-background text-foreground">
      {gate !== "ready" ? (
        <GateScreen />
      ) : (
        <>
          {!side && <AppSidebar />}
          <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
            {!side && <WorkspaceHeader />}
            <div className="flex min-h-0 min-w-0 flex-1 overflow-hidden">
              <ChatView />
              <DiffPanel />
              {!side && <WorkspaceTools />}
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
