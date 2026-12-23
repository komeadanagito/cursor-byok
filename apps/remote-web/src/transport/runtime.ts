//! Abstracts Capacitor native capabilities (secure storage, QR scan, push, live notifications, deep links).

export interface AgentNotificationConfig {
  deviceId: string;
  accountHash: string;
  scheme: string;
  ongoingEnabled: boolean;
}

export interface KeepAliveConfig {
  enabled: boolean;
  relayUrl: string;
  bearerToken: string;
  deviceId: string;
  accountHash: string;
}

export interface NativePushInfo {
  platform: "android" | "ios";
  osVersion: number;
  appVersion: string;
  bundleId: string;
  pushToken?: string | null;
  apsEnvironment?: "sandbox" | "production" | null;
  permissionGranted: boolean;
  supportsLiveUpdateSettings?: boolean;
}

interface QueryOneNativeBridge {
  secureGet(options: { key: string }): Promise<{ value: string | null }>;
  secureSet(options: { key: string; value: string }): Promise<void>;
  secureRemove(options: { key: string }): Promise<void>;
  scanQrCode(): Promise<{ text: string | null }>;
  getPushInfo?(): Promise<NativePushInfo>;
  requestNotificationPermission?(): Promise<{ granted: boolean }>;
  configureAgentNotifications?(options: AgentNotificationConfig): Promise<void>;
  clearAgentNotifications?(): Promise<void>;
  setThreadOnScreen?(options: { path: string | null }): Promise<void>;
  openLiveUpdateSettings?(): Promise<{ opened: boolean }>;
  setKeepAliveService?(options: KeepAliveConfig): Promise<void>;
  getInitialDeepLink(): Promise<{ url: string | null }>;
  setSystemBarsTheme?(options: { dark: boolean }): Promise<void>;
  addListener?(
    eventName: "deepLink" | "pushToken" | "liveActivityToken",
    listener: (payload: Record<string, unknown>) => void,
  ): Promise<{ remove: () => Promise<void> }>;
}

interface CapacitorWindow {
  Capacitor?: {
    isNativePlatform?: () => boolean;
    getPlatform?: () => string;
    Plugins?: {
      QueryOneNative?: QueryOneNativeBridge;
    };
  };
}

function cap(): CapacitorWindow["Capacitor"] | undefined {
  if (typeof window === "undefined") return undefined;
  return (window as unknown as CapacitorWindow).Capacitor;
}

function bridge(): QueryOneNativeBridge | undefined {
  return cap()?.Plugins?.QueryOneNative;
}

export function isMobileApp(): boolean {
  if (import.meta.env.VITE_MOBILE === "1") return true;
  if (cap()?.isNativePlatform?.()) return true;
  if (typeof window !== "undefined") {
    return (
      window.location.hostname === "app.queryone.local" ||
      window.location.protocol === "capacitor:"
    );
  }
  return false;
}

export function nativePlatform(): "android" | "ios" | "web" {
  const platform = cap()?.getPlatform?.();
  if (platform === "android" || platform === "ios") return platform;
  if (typeof navigator !== "undefined") {
    if (/Android/i.test(navigator.userAgent)) return "android";
    if (/iPhone|iPad|iPod/i.test(navigator.userAgent)) return "ios";
  }
  return "web";
}

export function hasNativeBridge(): boolean {
  return Boolean(bridge());
}

export async function secureGet(key: string): Promise<string | null> {
  const native = bridge();
  if (native) {
    try {
      const res = await native.secureGet({ key });
      return res?.value ?? null;
    } catch {
      if (cap()?.getPlatform?.() === "ios") return null;
    }
  }
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

export async function secureSet(key: string, value: string): Promise<void> {
  if (cap()?.getPlatform?.() !== "ios") {
    try {
      localStorage.setItem(key, value);
    } catch {
      // Ignore WebView storage restrictions.
    }
  }
  const native = bridge();
  if (native) {
    try {
      await native.secureSet({ key, value });
    } catch {
      // Ignore native failure when falling back.
    }
  }
}

export async function secureRemove(key: string): Promise<void> {
  try {
    localStorage.removeItem(key);
  } catch {
    // Ignore storage errors.
  }
  const native = bridge();
  if (native) {
    try {
      await native.secureRemove({ key });
    } catch {
      // Ignore native errors.
    }
  }
}

export async function scanQrCode(): Promise<string | null> {
  const native = bridge();
  if (!native) return null;
  try {
    const res = await native.scanQrCode();
    return res?.text?.trim() || null;
  } catch {
    return null;
  }
}

export async function getNativePushInfo(): Promise<NativePushInfo | null> {
  const native = bridge();
  if (!native) return null;
  try {
    return (await native.getPushInfo?.()) ?? null;
  } catch {
    return null;
  }
}

export async function requestNotificationPermission(): Promise<boolean> {
  const native = bridge();
  if (!native) return false;
  try {
    const res = await native.requestNotificationPermission?.();
    return Boolean(res?.granted);
  } catch {
    return false;
  }
}

export async function configureAgentNotifications(config: AgentNotificationConfig): Promise<void> {
  try {
    await bridge()?.configureAgentNotifications?.(config);
  } catch {
    // Non-fatal on unsupported builds.
  }
}

export async function clearAgentNotifications(): Promise<void> {
  try {
    await bridge()?.clearAgentNotifications?.();
  } catch {
    // Non-fatal.
  }
}

export function setThreadOnScreen(path: string | null): void {
  void bridge()?.setThreadOnScreen?.({ path }).catch(() => {});
}

export function setSystemBarsTheme(dark: boolean): void {
  void bridge()?.setSystemBarsTheme?.({ dark }).catch(() => {});
}

export async function openLiveUpdateSettings(): Promise<boolean> {
  try {
    const res = await bridge()?.openLiveUpdateSettings?.();
    return Boolean(res?.opened);
  } catch {
    return false;
  }
}

export async function setKeepAliveService(config: KeepAliveConfig): Promise<void> {
  try {
    await bridge()?.setKeepAliveService?.(config);
  } catch {
    // Non-fatal.
  }
}

export interface ParsedDeepLink {
  machineId: string;
  sessionId?: string;
}

/** Parses `queryone://m/<machineId>` or `queryone://m/<machineId>/s/<sessionId>` or `/m/...`. */
export function parseDeepLink(raw: string | null | undefined): ParsedDeepLink | null {
  if (!raw) return null;
  const trimmed = raw.trim();
  const match = /(?:^queryone:\/\/|^\/?)m\/([a-zA-Z0-9_-]{1,128})(?:\/s\/([^/?#]+))?/.exec(trimmed);
  if (!match) return null;
  const machineId = match[1];
  const sessionId = match[2] ? decodeURIComponent(match[2]) : undefined;
  return { machineId, sessionId };
}

export async function getInitialDeepLink(): Promise<ParsedDeepLink | null> {
  try {
    const res = await bridge()?.getInitialDeepLink();
    return parseDeepLink(res?.url);
  } catch {
    return null;
  }
}

export function subscribeNativeEvents(handlers: {
  onDeepLink?: (link: ParsedDeepLink) => void;
  onPushToken?: (token: string) => void;
  onLiveActivityToken?: (token: string) => void;
}): () => void {
  const native = bridge();
  if (!native?.addListener) return () => {};
  const handles: Promise<{ remove: () => Promise<void> }>[] = [];
  if (handlers.onDeepLink) {
    const cb = handlers.onDeepLink;
    handles.push(
      native.addListener("deepLink", (payload) => {
        const parsed = parseDeepLink(typeof payload.url === "string" ? payload.url : null);
        if (parsed) cb(parsed);
      }),
    );
  }
  if (handlers.onPushToken) {
    const cb = handlers.onPushToken;
    handles.push(
      native.addListener("pushToken", (payload) => {
        if (typeof payload.token === "string" && payload.token.trim()) {
          cb(payload.token.trim());
        }
      }),
    );
  }
  if (handlers.onLiveActivityToken) {
    const cb = handlers.onLiveActivityToken;
    handles.push(
      native.addListener("liveActivityToken", (payload) => {
        if (typeof payload.token === "string" && payload.token.trim()) {
          cb(payload.token.trim());
        }
      }),
    );
  }
  return () => {
    for (const handle of handles) {
      void handle.then((sub) => sub.remove()).catch(() => {});
    }
  };
}
