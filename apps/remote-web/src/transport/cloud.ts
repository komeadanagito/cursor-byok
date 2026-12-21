//! Cookie-free Bearer API client for QueryOne mobile relay account, directory, approvals, and push.

export const DEFAULT_RELAY_URL = "https://remote.queryone.casa";

export interface RelayActivityCounts {
  running: number;
  waiting_for_approval: number;
  waiting_for_input: number;
  completed: number;
  failed: number;
}

export interface MobileEnvironment {
  id: string;
  name: string;
  online: boolean;
  url: string;
  activity: RelayActivityCounts;
}

export interface MobileSessionDevice {
  id: string;
  name: string;
  kind: "browser" | "mobile";
  platform: "web" | "android" | "ios";
  current: boolean;
  issued_at_ms: number;
}

export interface MobileAccountSession {
  session_id: string;
  account_hash: string;
  user: { email: string };
  environments: MobileEnvironment[];
  devices: MobileSessionDevice[];
  token?: string;
}

export interface MobileTwoFactorChallenge {
  requires_2fa: true;
  temp_token: string;
  user_email_masked: string;
}

export interface MobileHostRequest {
  requestId: string;
  environmentPublicKey: string;
  hostKeyThumbprint: string;
  status: "pending" | "approved";
  expiresAt: string;
  reported: {
    hostName: string;
    platform?: string;
    arch?: string;
    version?: string;
  };
  verifiedCode?: string | null;
}

export interface MobilePushPreferences {
  liveActivitiesEnabled: boolean;
  notificationsEnabled: boolean;
  notifyOnApproval: boolean;
  notifyOnInput: boolean;
  notifyOnCompletion: boolean;
  notifyOnFailure: boolean;
  hideTitles: boolean;
}

export interface ParsedPairingLink {
  relayUrl: string;
  machineId: string;
  code?: string;
}

export class MobileRelayError extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

function isPrivateLanHost(hostname: string): boolean {
  if (hostname === "localhost" || hostname === "127.0.0.1" || hostname === "[::1]") return true;
  if (hostname.endsWith(".local")) return true;
  if (/^10\.\d{1,3}\.\d{1,3}\.\d{1,3}$/.test(hostname)) return true;
  if (/^192\.168\.\d{1,3}\.\d{1,3}$/.test(hostname)) return true;
  const m172 = /^172\.(\d{1,3})\.\d{1,3}\.\d{1,3}$/.exec(hostname);
  if (m172) {
    const second = Number(m172[1]);
    if (second >= 16 && second <= 31) return true;
  }
  return false;
}

/** Validates an HTTPS origin (or loopback/LAN HTTP for self-hosted testing) with no path or query. */
export function normalizeRelayUrl(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  let url: URL;
  try {
    url = new URL(trimmed);
  } catch {
    return null;
  }
  if (url.protocol !== "https:" && !(url.protocol === "http:" && isPrivateLanHost(url.hostname))) {
    return null;
  }
  if (url.username || url.password || url.search || url.hash) return null;
  if (url.pathname && url.pathname !== "/") return null;
  return url.origin;
}

function extractPairingCode(url: URL): string | undefined {
  const rawHash = url.hash.replace(/^#/, "").trim();
  if (rawHash) {
    const pairMatch = /^(?:pair|code)=(.+)$/i.exec(rawHash);
    const value = (pairMatch ? pairMatch[1] : rawHash).trim();
    if (value) return decodeURIComponent(value);
  }
  const queryCode = url.searchParams.get("code")?.trim() || url.searchParams.get("pair")?.trim();
  return queryCode || undefined;
}

/** Parses a desktop QR pairing URL like `https://relay.example/m/<machineId>/#<code?>`. */
export function parsePairingQrLink(raw: string): ParsedPairingLink | null {
  const trimmed = raw.trim();
  let url: URL;
  try {
    url = new URL(trimmed);
  } catch {
    return null;
  }
  const relayUrl = normalizeRelayUrl(url.origin);
  if (!relayUrl) return null;
  // Matches desktop remoteAccess.ts machine ID rule (supports both `m<16hex>` and 32-hex UUIDs).
  const match = /^\/m\/([a-zA-Z0-9_-]{1,128})\/?$/.exec(url.pathname);
  if (!match) return null;
  return {
    relayUrl,
    machineId: match[1],
    code: extractPairingCode(url),
  };
}

// T3 packages/shared/src/hostRequest.ts Crockford-like verification code for passwordless host link.
const CODE_ALPHABET = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

async function sha256Bytes(bytes: Uint8Array): Promise<Uint8Array> {
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  const digest = await crypto.subtle.digest("SHA-256", copy);
  return new Uint8Array(digest);
}

function bytesToHex(bytes: Uint8Array): string {
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}

function pemToDer(pem: string): Uint8Array | null {
  const normalized = pem.replace(/\\n/g, "\n");
  const body = normalized
    .replace(/-----BEGIN [A-Z ]+-----/g, "")
    .replace(/-----END [A-Z ]+-----/g, "")
    .replace(/\s+/g, "");
  if (!body) return null;
  try {
    const bin = atob(body);
    const out = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
    return out;
  } catch {
    return null;
  }
}

export async function verifyHostRequestCode(req: MobileHostRequest): Promise<string | null> {
  const der = pemToDer(req.environmentPublicKey);
  if (!der) return null;
  const thumbprint = bytesToHex(await sha256Bytes(der));
  if (thumbprint !== req.hostKeyThumbprint.toLowerCase()) return null;
  const input = new TextEncoder().encode(`t3-host-request-code:v1:${req.requestId}:${thumbprint}`);
  const hash = await sha256Bytes(input);
  let chars = "";
  for (let i = 0; i < 8; i++) {
    chars += CODE_ALPHABET[hash[i] & 31];
  }
  return `${chars.slice(0, 4)}-${chars.slice(4)}`;
}

async function mobileFetch(
  relayUrl: string,
  path: string,
  options: {
    method?: string;
    token?: string;
    body?: unknown;
  } = {},
): Promise<Response> {
  const headers: Record<string, string> = {};
  if (options.token) headers.authorization = `Bearer ${options.token}`;
  if (options.body !== undefined) headers["content-type"] = "application/json";
  const resp = await fetch(`${relayUrl}${path}`, {
    method: options.method ?? "GET",
    headers,
    body: options.body !== undefined ? JSON.stringify(options.body) : undefined,
    cache: "no-store",
  });
  return resp;
}

async function parseJsonOrThrow<T>(resp: Response): Promise<T> {
  if (resp.status === 204) return undefined as T;
  const data = await resp.json().catch(() => null);
  if (!resp.ok) {
    const msg =
      (data && typeof data.error === "string" && data.error) || `HTTP ${resp.status}`;
    throw new MobileRelayError(resp.status, msg);
  }
  return data as T;
}

export async function mobileLogin(
  relayUrl: string,
  email: string,
  password: string,
  platform: "android" | "ios" | "web",
  deviceName: string,
): Promise<
  | { kind: "authenticated"; session: MobileAccountSession; token: string }
  | { kind: "2fa"; challenge: MobileTwoFactorChallenge }
> {
  const resp = await mobileFetch(relayUrl, "/api/mobile/login", {
    method: "POST",
    body: {
      email: email.trim(),
      password,
      platform: platform === "ios" ? "ios" : "android",
      device_name: deviceName,
    },
  });
  if (resp.status === 202) {
    const challenge = await parseJsonOrThrow<MobileTwoFactorChallenge>(resp);
    return { kind: "2fa", challenge };
  }
  const session = await parseJsonOrThrow<MobileAccountSession>(resp);
  if (!session.token) throw new MobileRelayError(502, "missing mobile token");
  return { kind: "authenticated", session, token: session.token };
}

export async function mobileLogin2fa(
  relayUrl: string,
  tempToken: string,
  totpCode: string,
): Promise<{ session: MobileAccountSession; token: string }> {
  const resp = await mobileFetch(relayUrl, "/api/mobile/login/2fa", {
    method: "POST",
    body: { temp_token: tempToken, totp_code: totpCode.trim() },
  });
  const session = await parseJsonOrThrow<MobileAccountSession>(resp);
  if (!session.token) throw new MobileRelayError(502, "missing mobile token");
  return { session, token: session.token };
}

export async function fetchMobileSession(
  relayUrl: string,
  token: string,
): Promise<MobileAccountSession> {
  const resp = await mobileFetch(relayUrl, "/api/mobile/session", { token });
  return parseJsonOrThrow<MobileAccountSession>(resp);
}

export async function mobileLogout(relayUrl: string, token: string): Promise<void> {
  const resp = await mobileFetch(relayUrl, "/api/mobile/logout", {
    method: "POST",
    token,
    body: {},
  });
  await parseJsonOrThrow<void>(resp);
}

export async function mobileLogoutDevice(
  relayUrl: string,
  token: string,
  deviceId: string,
): Promise<void> {
  const resp = await mobileFetch(
    relayUrl,
    `/api/mobile/devices/${encodeURIComponent(deviceId)}/logout`,
    { method: "POST", token, body: {} },
  );
  await parseJsonOrThrow<void>(resp);
}

export async function fetchMobileHostRequests(
  relayUrl: string,
  token: string,
): Promise<MobileHostRequest[]> {
  const resp = await mobileFetch(relayUrl, "/api/mobile/host-requests", { token });
  const data = await parseJsonOrThrow<{ requests: MobileHostRequest[] }>(resp);
  const valid = (data.requests ?? []).filter(
    (r) =>
      (r.status === "pending" || r.status === "approved") &&
      Date.parse(r.expiresAt) > Date.now(),
  );
  return Promise.all(
    valid.map(async (row) => ({
      ...row,
      verifiedCode: await verifyHostRequestCode(row),
    })),
  );
}

export async function decideMobileHostRequest(
  relayUrl: string,
  token: string,
  request: MobileHostRequest,
  approve: boolean,
): Promise<void> {
  const action = approve ? "approve" : "reject";
  const resp = await mobileFetch(
    relayUrl,
    `/api/mobile/host-requests/${encodeURIComponent(request.requestId)}/${action}`,
    {
      method: "POST",
      token,
      body: approve ? { hostKeyThumbprint: request.hostKeyThumbprint } : {},
    },
  );
  await parseJsonOrThrow<unknown>(resp);
}

export async function registerMobilePushDevice(
  relayUrl: string,
  token: string,
  payload: {
    deviceId: string;
    platform: "android" | "ios";
    osVersion: number;
    appVersion?: string;
    bundleId: string;
    apsEnvironment?: "sandbox" | "production" | null;
    pushToken?: string | null;
    pushToStartToken?: string | null;
    preferences: MobilePushPreferences;
  },
): Promise<void> {
  const resp = await mobileFetch(relayUrl, "/api/mobile/push/device", {
    method: "PUT",
    token,
    body: payload,
  });
  await parseJsonOrThrow<unknown>(resp);
}

export async function registerMobileLiveActivity(
  relayUrl: string,
  token: string,
  deviceId: string,
  activityPushToken: string,
): Promise<void> {
  const resp = await mobileFetch(relayUrl, "/api/mobile/push/live-activity", {
    method: "PUT",
    token,
    body: { deviceId, activityPushToken },
  });
  await parseJsonOrThrow<unknown>(resp);
}
