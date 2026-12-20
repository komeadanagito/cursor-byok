//! Regression tests for relay-safe URL resolution and browser identity across `/m/<id>` and `/preview`.
import { describe, expect, it } from "vitest";

import { baseHref, browserId, isRelayMount, KEEPALIVE_REQUEST, resolveUrl } from "./link";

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

  it("uses the server-supported overview probe for keepalive instead of ping", () => {
    expect(KEEPALIVE_REQUEST).toBe("overview");
  });
});
