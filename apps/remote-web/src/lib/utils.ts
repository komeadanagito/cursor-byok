//! Shared class-name merging, relative timestamps, and workspace path formatting.
import { clsx, type ClassValue } from "clsx";
import { twMerge } from "tailwind-merge";

export function cn(...inputs: ClassValue[]) {
  return twMerge(clsx(inputs));
}

export function isMacPlatform(): boolean {
  if (typeof navigator === "undefined") return false;
  return /Mac|iPhone|iPad|iPod/i.test(navigator.platform || navigator.userAgent);
}

export function formatRelativeTime(timestampMs: number | undefined | null, zh: boolean): string {
  if (!timestampMs || !Number.isFinite(timestampMs)) return "";
  const deltaSec = Math.max(0, Math.floor((Date.now() - timestampMs) / 1000));
  if (deltaSec < 45) return zh ? "刚刚" : "now";
  const mins = Math.floor(deltaSec / 60);
  if (mins < 60) return zh ? `${mins}m` : `${mins}m`;
  const hours = Math.floor(mins / 60);
  if (hours < 24) return zh ? `${hours}h` : `${hours}h`;
  const days = Math.floor(hours / 24);
  if (days < 30) return zh ? `${days}d` : `${days}d`;
  const months = Math.floor(days / 30);
  return zh ? `${months}mo` : `${months}mo`;
}

export function workspaceTitle(ws: { id: string; title?: string | null } | null | undefined): string {
  if (!ws) return "";
  if (ws.title && ws.title.trim()) return ws.title.trim();
  const normalized = ws.id.replace(/[\\/]+$/, "");
  const parts = normalized.split(/[\\/]/).filter(Boolean);
  return parts.at(-1) || ws.id;
}

export function deviceName(ua: string): string {
  const os = /iPhone|iPad/.test(ua)
    ? "iOS"
    : /Android/.test(ua)
      ? "Android"
      : /Mac/.test(ua)
        ? "macOS"
        : /Windows/.test(ua)
          ? "Windows"
          : /Linux/.test(ua)
            ? "Linux"
            : "Web";
  const browser = /Edg\//.test(ua)
    ? "Edge"
    : /Chrome\//.test(ua)
      ? "Chrome"
      : /Firefox\//.test(ua)
        ? "Firefox"
        : /Safari\//.test(ua)
          ? "Safari"
          : "Browser";
  return `${os} · ${browser}`;
}
