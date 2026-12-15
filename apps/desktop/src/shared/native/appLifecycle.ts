import { getVersion, setDockVisibility } from "@tauri-apps/api/app";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { disable, enable, isEnabled } from "@tauri-apps/plugin-autostart";
import { api, type DesktopSettings } from "../api";
import { desktopPlatform } from "./platform";

export function hasNativeAppLifecycle(): boolean {
  return isTauri();
}

export function hasDockVisibilitySetting(): boolean {
  return hasNativeAppLifecycle() && desktopPlatform() === "macos";
}

export async function currentAppVersion(): Promise<string> {
  return hasNativeAppLifecycle() ? getVersion() : "dev";
}

export async function readAutostart(): Promise<boolean> {
  return isEnabled();
}

export async function writeAutostart(enabled: boolean): Promise<void> {
  await (enabled ? enable() : disable());
}

export async function readDesktopSettings(): Promise<DesktopSettings> {
  return api.desktopSettings();
}

export async function writeSilentStart(silentStart: boolean): Promise<void> {
  const settings = await readDesktopSettings();
  await api.setDesktopSettings({ ...settings, silent_start: silentStart });
}

export async function writeDockIconVisibility(visible: boolean): Promise<void> {
  const settings = await readDesktopSettings();
  await setDockVisibility(visible);
  try {
    await api.setDesktopSettings({ ...settings, show_dock_icon: visible });
  } catch (cause) {
    await setDockVisibility(settings.show_dock_icon).catch(() => {});
    throw cause;
  }
}

export type AppUpdate = {
  version: string;
  releaseUrl: string;
  notes: string | null;
  canInstallInApp: boolean;
  install(): Promise<void>;
  close(): Promise<void>;
};

type PortableUpdateInfo = {
  version: string;
  releaseUrl: string;
  notes?: string | null;
  canInstallInApp?: boolean;
};

export async function checkForUpdate(): Promise<AppUpdate | null> {
  const update = await invoke<PortableUpdateInfo | null>("check_portable_update");
  if (!update) return null;
  return {
    version: update.version,
    releaseUrl: update.releaseUrl,
    notes: update.notes ?? null,
    canInstallInApp: Boolean(update.canInstallInApp),
    install: () => invoke("install_portable_update", { expectedVersion: update.version }),
    close: async () => {},
  };
}

export async function installUpdate(update: AppUpdate): Promise<void> {
  await update.install();
}
