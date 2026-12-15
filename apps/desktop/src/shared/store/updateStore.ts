import { useSyncExternalStore } from "react";
import {
  checkForUpdate,
  hasNativeAppLifecycle,
  installUpdate,
  type AppUpdate,
} from "../native/appLifecycle";

const AUTO_CHECK_STORAGE_KEY = "cursor-byok:auto-check-updates";

function readAutoCheckPreference(): boolean {
  try {
    return localStorage.getItem(AUTO_CHECK_STORAGE_KEY) !== "false";
  } catch {
    return true;
  }
}

export type UpdateSnapshot = {
  availableVersion: string | null;
  releaseUrl: string | null;
  notes: string | null;
  canInstallInApp: boolean;
  checking: boolean;
  installing: boolean;
  autoCheckEnabled: boolean;
  dismissedVersion: string | null;
};

let snapshot: UpdateSnapshot = {
  availableVersion: null,
  releaseUrl: null,
  notes: null,
  canInstallInApp: false,
  checking: false,
  installing: false,
  autoCheckEnabled: readAutoCheckPreference(),
  dismissedVersion: null,
};
let availableUpdate: AppUpdate | null = null;
let pendingCheck: Promise<string | null> | null = null;
const listeners = new Set<() => void>();

function update(patch: Partial<UpdateSnapshot>) {
  snapshot = { ...snapshot, ...patch };
  listeners.forEach((listener) => listener());
}

async function replaceAvailableUpdate(next: AppUpdate | null) {
  const previous = availableUpdate;
  availableUpdate = next;
  update({
    availableVersion: next?.version ?? null,
    releaseUrl: next?.releaseUrl ?? null,
    notes: next?.notes ?? null,
    canInstallInApp: next?.canInstallInApp ?? false,
    ...(next && snapshot.dismissedVersion !== next.version ? { dismissedVersion: null } : {}),
  });
  if (previous && previous !== next) await previous.close();
}

export const updateStore = {
  subscribe(listener: () => void) {
    listeners.add(listener);
    return () => listeners.delete(listener);
  },
  getSnapshot: () => snapshot,

  setAutoCheckEnabled(enabled: boolean) {
    try {
      localStorage.setItem(AUTO_CHECK_STORAGE_KEY, enabled ? "true" : "false");
    } catch {
      // Keep the updated preference in memory when localStorage is unavailable.
    }
    update({ autoCheckEnabled: enabled });
  },

  dismissReminder() {
    if (!snapshot.availableVersion) return;
    update({ dismissedVersion: snapshot.availableVersion });
  },

  async check(): Promise<string | null> {
    if (!hasNativeAppLifecycle()) return null;
    if (pendingCheck) return pendingCheck;
    update({ checking: true });
    pendingCheck = (async () => {
      const next = await checkForUpdate();
      await replaceAvailableUpdate(next);
      return next?.version ?? null;
    })();
    try {
      return await pendingCheck;
    } finally {
      pendingCheck = null;
      update({ checking: false });
    }
  },

  async install(): Promise<void> {
    const current = availableUpdate;
    if (!current || !current.canInstallInApp) return;
    update({ installing: true });
    try {
      await installUpdate(current);
    } finally {
      update({ installing: false });
    }
  },
};

export function useUpdateStore(): UpdateSnapshot {
  return useSyncExternalStore(updateStore.subscribe, updateStore.getSnapshot);
}
