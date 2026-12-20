//! Projects T3 host enrollment status while keeping the original server, account and code together.
import type { RemoteHostRequest } from "../../shared/api";
import { relayOrigin } from "./remoteAccess.ts";

// From T3 connectRequest.ts and cloud/HostEnrollment.ts.
const ADDRESS_PATTERN = /^[^\s@]+@[^\s@]+\.[^\s@]+$/u;

export const isActiveHostRequestStatus = (status: RemoteHostRequest["status"]): boolean =>
  status === "pending" || status === "approved";

export function hostRequestTarget(server: string, address: string) {
  const email = address.trim();
  const server_url = relayOrigin(server);
  return server_url && ADDRESS_PATTERN.test(email) ? { server_url, email } : null;
}

// As in T3's requestStatusCommand, the only transition inferred locally is expiry.
export function currentHostRequest(record: RemoteHostRequest | null, now: number, origin?: string): RemoteHostRequest | null {
  if (!record?.request_id || !Number.isFinite(record.expires_at_ms)) return null;
  if (relayOrigin(record.server_url) !== record.server_url || (origin && origin !== record.server_url)) return null;
  const expired = isActiveHostRequestStatus(record.status) && record.expires_at_ms <= now;
  const status = expired ? "expired" : record.status;
  if (!isActiveHostRequestStatus(status)) return { ...record, status, code: "" };
  // packages/shared/src/hostRequest.ts uses eight Crockford base32 digits.
  return /^[0-9A-HJKMNP-TV-Z]{4}-[0-9A-HJKMNP-TV-Z]{4}$/.test(record.code) ? record : null;
}

export function sameHostRequest(expected: RemoteHostRequest, next: RemoteHostRequest) {
  return expected.request_id === next.request_id && expected.server_url === next.server_url &&
    expected.email.toLowerCase() === next.email.toLowerCase() &&
    (!isActiveHostRequestStatus(next.status) || expected.code === next.code);
}
