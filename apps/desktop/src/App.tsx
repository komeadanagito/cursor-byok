import { useEffect, useRef } from "react";
import { HashRouter, Navigate, Route, Routes } from "react-router-dom";
import { TooltipProvider } from "./shared/ui/Tooltip";
import { ErrorBoundary } from "./shared/ui/ErrorBoundary";
import { MessageProvider } from "./shared/ui/MessageProvider";
import { useMessage } from "./shared/ui/message";
import { AppFrame } from "./shell/AppFrame";
import { AppLayout } from "./shell/AppLayout";
import { AgentProviderPage } from "./features/agents/AgentProviderPage";
import { AntigravityPage } from "./features/agents/AntigravityPage";
import { CallsPage } from "./features/calls/CallsPage";
import { CallDetailsPage } from "./features/calls/CallDetailsPage";
import { CursorSettingsPage } from "./features/models/CursorSettingsPage";
import { ZedSettingsPage } from "./features/models/ZedSettingsPage";
import { HomePage } from "./features/home/HomePage";
import { PluginManagementPage } from "./features/plugins/PluginManagementPage";
import { AgentPage } from "./features/remote/AgentPage";
import { RemoteControlPage } from "./features/remote/RemoteControlPage";
import { SettingsPage } from "./features/settings/SettingsPage";
import { useAppStore } from "./shared/store/appStore";
import { updateStore, useUpdateStore } from "./shared/store/updateStore";

const AUTO_UPDATE_CHECK_INTERVAL_MS = 6 * 60 * 60 * 1_000;

export function App() {
  return (
    <TooltipProvider>
      <HashRouter>
        <Routes>
          <Route path="calls/:callId" element={<ErrorBoundary><CallDetailsPage /></ErrorBoundary>} />
          <Route element={<AppFrame />}>
            <Route path="remote/agent" element={<AgentPage />} />
            <Route element={<AppLayout />}>
              <Route index element={<HomePage />} />
              <Route path="calls" element={<CallsPage />} />
              <Route path="harness/cursor" element={<CursorSettingsPage />} />
              <Route path="harness/zed" element={<ZedSettingsPage />} />
              <Route path="harness/claude" element={<AgentProviderPage agentId="claude_code" />} />
              <Route path="harness/codex" element={<AgentProviderPage agentId="codex" />} />
              <Route path="harness/antigravity" element={<AntigravityPage />} />
              <Route path="remote" element={<RemoteControlPage />} />
              <Route path="plugins" element={<PluginManagementPage />} />
              <Route path="settings" element={<SettingsPage />} />
            </Route>
            <Route path="*" element={<Navigate to="/" replace />} />
          </Route>
        </Routes>
      </HashRouter>
      <AppMessages />
    </TooltipProvider>
  );
}

function AppMessages() {
  const { error } = useAppStore();
  const { autoCheckEnabled } = useUpdateStore();
  const previousError = useRef<string | null>(null);
  const lastAutomaticUpdateCheckAt = useRef(0);
  const showMessage = useMessage();

  useEffect(() => {
    if (error && error !== previousError.current) showMessage(error);
    previousError.current = error;
  }, [error, showMessage]);

  useEffect(() => {
    if (!autoCheckEnabled) return;
    let disposed = false;
    const checkAutomatically = () => {
      const now = Date.now();
      if (now - lastAutomaticUpdateCheckAt.current < AUTO_UPDATE_CHECK_INTERVAL_MS) return;
      lastAutomaticUpdateCheckAt.current = now;
      // Only fetch release metadata; never download or install automatically.
      void updateStore.check().catch(() => {
        if (!disposed) lastAutomaticUpdateCheckAt.current = 0;
        // Automatic checks are best-effort; manual checks in Settings report errors.
      });
    };
    const checkWhenVisible = () => {
      if (document.visibilityState === "visible") checkAutomatically();
    };

    checkAutomatically();
    window.addEventListener("focus", checkAutomatically);
    window.addEventListener("online", checkAutomatically);
    document.addEventListener("visibilitychange", checkWhenVisible);
    const timer = window.setInterval(checkAutomatically, AUTO_UPDATE_CHECK_INTERVAL_MS);
    return () => {
      disposed = true;
      window.removeEventListener("focus", checkAutomatically);
      window.removeEventListener("online", checkAutomatically);
      document.removeEventListener("visibilitychange", checkWhenVisible);
      window.clearInterval(timer);
    };
  }, [autoCheckEnabled]);

  return <MessageProvider />;
}
