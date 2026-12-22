//! Regression tests for relay-safe URL resolution, mobile target routing, QR parsing, and deep links.
import { describe, expect, it, vi } from "vitest";

import { normalizeRelayUrl, parsePairingQrLink } from "./cloud";
import {
  baseHref,
  browserId,
  isRelayMount,
  KEEPALIVE_REQUEST,
  RemoteLink,
  resolveUrl,
  WS_CLOSE_UNLINKED,
  type ConnectionTarget,
} from "./link";
import { parseDeepLink } from "./runtime";

it("delivers a folder page before the next add-project reply on the same connection", async () => {
  let receive: (ev: { data: string }) => void;
  class Socket {
    static OPEN = 1;
    readyState = 1;
    set onmessage(value: typeof receive) { receive = value; }
    send() {}
    close() {}
  }
  vi.stubGlobal("WebSocket", Socket);
  vi.stubGlobal("window", Object.assign(new EventTarget(), {
    location: { href: "https://remote.example/" }, setTimeout: vi.fn(), clearTimeout: vi.fn(),
  }));
  vi.stubGlobal("document", new EventTarget());
  const link = new RemoteLink("host", "token", {
    onOpen: vi.fn(), onClose: vi.fn(), onSlow: vi.fn(), onUnpaired: vi.fn(), onMessage: vi.fn(),
  });
  try {
    link.connect();
    const folders = link.command({ type: "list_directories" });
    const add = link.command({ type: "add_project", path: "/workspace" });
    const page = { type: "directories", path: "/", separator: "/", names: ["workspace"], roots: ["/"], next: null };
    receive!({ data: JSON.stringify(page) });
    receive!({ data: JSON.stringify({ type: "done" }) });
    expect(await folders).toEqual(page);
    expect(await add).toEqual({ type: "done" });
  } finally {
    link.destroy();
    vi.unstubAllGlobals();
  }
});

describe("relay URL resolution", () => {
  it("resolves API and WS paths beneath machine and preview mounts even without a trailing slash", () => {
    expect(baseHref({ href: "https://remote.queryone.casa/m/abc123?foo=1#code" })).toBe(
      "https://remote.queryone.casa/m/abc123/",
    );
    expect(resolveUrl("api/pair", { href: "https://remote.queryone.casa/m/abc123" })).toBe(
      "https://remote.queryone.casa/m/abc123/api/pair",
    );
    expect(resolveUrl("ws", { href: "https://remote.queryone.casa/preview" })).toBe(
      "https://remote.queryone.casa/preview/ws",
    );
  });

  it("resolves mobile app target paths under /mobile/m/<id>/ independent of window.location", () => {
    const target: ConnectionTarget = {
      mode: "mobile",
      relayUrl: "https://relay.example.com/",
      machineId: "0123456789abcdef0123456789abcdef",
    };
    const fakeLoc = { href: "https://app.queryone.local/", host: "app.queryone.local", pathname: "/" };
    expect(resolveUrl("api/pair", fakeLoc, target)).toBe(
      "https://relay.example.com/mobile/m/0123456789abcdef0123456789abcdef/api/pair",
    );
    expect(resolveUrl("ws", fakeLoc, target)).toBe(
      "https://relay.example.com/mobile/m/0123456789abcdef0123456789abcdef/ws",
    );
    expect(browserId(fakeLoc, target)).toBe(
      "relay.example.com/m/0123456789abcdef0123456789abcdef",
    );
  });

  it("normalizes browserId with or without trailing slash", () => {
    expect(browserId({ host: "remote.queryone.casa", pathname: "/m/box1/" })).toBe(
      "remote.queryone.casa/m/box1",
    );
    expect(browserId({ host: "remote.queryone.casa", pathname: "/m/box1" })).toBe(
      "remote.queryone.casa/m/box1",
    );
    expect(browserId({ host: "127.0.0.1:3001", pathname: "/" })).toBe("127.0.0.1:3001");
  });

  it("identifies relay mounts accurately", () => {
    expect(isRelayMount({ pathname: "/m/box1/" })).toBe(true);
    expect(isRelayMount({ pathname: "/preview/" })).toBe(true);
    expect(isRelayMount({ pathname: "/" })).toBe(false);
  });

  it("uses the server-supported overview probe and 4403 unlink close code", () => {
    expect(KEEPALIVE_REQUEST).toBe("overview");
    expect(WS_CLOSE_UNLINKED).toBe(4403);
  });
});

describe("mobile relay URL, QR link, and deep link parsing", () => {
  it("accepts HTTPS origins plus loopback or private LAN HTTP origins for relayUrl", () => {
    expect(normalizeRelayUrl("https://Remote.QueryOne.Casa/")).toBe("https://remote.queryone.casa");
    expect(normalizeRelayUrl("http://127.0.0.1:8090")).toBe("http://127.0.0.1:8090");
    expect(normalizeRelayUrl("http://192.168.1.50:8787/")).toBe("http://192.168.1.50:8787");
    expect(normalizeRelayUrl("http://10.0.0.8:8787")).toBe("http://10.0.0.8:8787");
    expect(normalizeRelayUrl("http://evil.example")).toBeNull();
    expect(normalizeRelayUrl("https://relay.example/subpath")).toBeNull();
  });

  it("extracts relay origin, machineId (m-prefixed or 32-hex), and optional code from QR links", () => {
    const id = "abcdef0123456789abcdef0123456789";
    expect(parsePairingQrLink("https://remote.queryone.casa/m/me0427d3482414ab1/#secret123")).toEqual({
      relayUrl: "https://remote.queryone.casa",
      machineId: "me0427d3482414ab1",
      code: "secret123",
    });
    expect(parsePairingQrLink(`https://remote.queryone.casa/m/${id}/#secret123`)).toEqual({
      relayUrl: "https://remote.queryone.casa",
      machineId: id,
      code: "secret123",
    });
    expect(parsePairingQrLink(`https://remote.queryone.casa/m/${id}#pair=abc999`)).toEqual({
      relayUrl: "https://remote.queryone.casa",
      machineId: id,
      code: "abc999",
    });
    expect(parsePairingQrLink(`http://192.168.1.50:8787/m/${id}/?code=lan456`)).toEqual({
      relayUrl: "http://192.168.1.50:8787",
      machineId: id,
      code: "lan456",
    });
    expect(parsePairingQrLink(`https://remote.queryone.casa/m/${id}`)).toEqual({
      relayUrl: "https://remote.queryone.casa",
      machineId: id,
      code: undefined,
    });
    expect(parsePairingQrLink("https://remote.queryone.casa/m/bad/path/#abc")).toBeNull();
  });

  it("parses queryone:// notification deep links to machine and session", () => {
    const id = "me0427d3482414ab1";
    expect(parseDeepLink(`queryone://m/${id}/s/thread%2042`)).toEqual({
      machineId: id,
      sessionId: "thread 42",
    });
    expect(parseDeepLink(`/m/${id}`)).toEqual({
      machineId: id,
      sessionId: undefined,
    });
    expect(parseDeepLink("https://other.example/")).toBeNull();
  });
});
