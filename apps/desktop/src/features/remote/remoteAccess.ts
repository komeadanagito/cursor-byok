//! Projects T3 Code's pairing, approval and machine lists onto the QueryOne relay snapshot.
import type { PairingLink, RemoteEnvironments, RemoteStatus, WebTunnelLoginResponse, WebTunnelStatus } from "../../shared/api";

export function relayOrigin(value: string): string | null {
  // A URL parser erases dot segments, empty fragments and embedded whitespace.
  // Reject them before normalizing, as in the relay's origin.rs.
  const raw = value.trim();
  if (!/^https?:\/\/[^\s/\\@?#]+\/*$/i.test(raw)) return null;
  try {
    const url = new URL(raw);
    const loopback = ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname);
    if (url.protocol !== "https:" && !(loopback && url.protocol === "http:")) return null;
    if (url.port === "0") return null;
    return url.origin;
  } catch {
    return null;
  }
}

function matchesMachine(origin: string | null, id: string, url: string | null): boolean {
  return Boolean(origin) && /^[a-zA-Z0-9_-]{1,128}$/.test(id) && url === `${origin}/m/${id}`;
}

export function verificationChallenge(response: WebTunnelLoginResponse, origin: string) {
  if (!response.requires_2fa) return null;
  if (!response.temp_token) throw new Error(t("未收到两步验证凭据，请重新登录"));
  return { token: response.temp_token, origin };
}

export function canPairLan(status: RemoteStatus | null): boolean {
  return status?.enabled === true;
}

export function canPair({ enabled, web_tunnel }: RemoteStatus): boolean {
  const { bound, phase, server_url, machine_id, url } = web_tunnel;
  return enabled && bound && phase === "connected" && matchesMachine(relayOrigin(server_url), machine_id, url);
}

// T3's PairingLinkListRow only reveals the credential to the session that created it.
export function activePairing(status: RemoteStatus, credential: PairingLink | null, now: number) {
  const { pairing, web_tunnel } = status;
  if (!status.enabled || !pairing || pairing.expires_at_ms <= now) return null;
  const matches = credential?.id === pairing.id &&
    credential.expires_at_ms === pairing.expires_at_ms &&
    ((canPair(status) && credential.web.link.startsWith(`${web_tunnel.url}/#`)) ||
      (status.lan_url && credential.web.link.startsWith(`${status.lan_url}/#`)));
  return { ...pairing, web: matches ? credential.web : null };
}

export function secondsLeft(deadline: number, now: number): number {
  return Math.max(0, Math.ceil((deadline - now) / 1000));
}

// As in connectDeviceApprovalPrompts, handle the oldest pending request first.
export function waitingApprovals(requests: RemoteStatus["approvals"], now: number) {
  return requests.filter(request => request.expires_at_ms > now)
    .sort((left, right) => left.expires_at_ms - right.expires_at_ms);
}

// The desktop is the host, so only the online and issued-at keys from ConnectionsSettings.logic.ts apply.
export function sortDesktopClientSessions(sessions: RemoteStatus["devices"]) {
  if (sessions.length < 2) return [...sessions];
  return sessions
    .map((session) => ({ session, time: session.paired_at_ms }))
    .sort(
      (left, right) =>
        Number(right.session.online) - Number(left.session.online) ||
        right.time - left.time,
    )
    .map(({ session }) => session);
}

// T3 AgentActivity.tsx phasePriority puts decisions ahead of failures and ongoing work.
const activityPriority = ["waiting_for_approval", "waiting_for_input", "failed", "running", "completed"] as const;

export function environmentActivity(machine: RemoteEnvironments["environments"][number]) {
  if (!machine.online) return [];
  return activityPriority.filter(phase => machine.activity[phase] > 0)
    .map(phase => ({ phase, count: machine.activity[phase] }));
}

// CloudEnvironmentConnectRows never offers this machine as a remote connection.
export function cloudEnvironmentRows(environments: RemoteEnvironments["environments"], tunnel: WebTunnelStatus) {
  const origin = relayOrigin(tunnel.server_url);
  if (!tunnel.bound || !origin) return [];
  const seen = new Set([tunnel.machine_id]);
  return environments.filter(({ id, url }) => {
    if (seen.has(id) || !matchesMachine(origin, id, url)) return false;
    seen.add(id);
    return true;
  });
}
