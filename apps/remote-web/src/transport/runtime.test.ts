//! Verifies optional iOS capabilities and credential persistence.
import { afterEach, expect, test, vi } from "vitest";
import { secureGet, secureSet, setThreadOnScreen } from "./runtime";

afterEach(() => vi.unstubAllGlobals());

test("iOS credentials are stored only in Keychain", async () => {
  const secureSetNative = vi.fn().mockResolvedValue(undefined);
  const storage = { setItem: vi.fn(), getItem: vi.fn().mockReturnValue("stale") };
  vi.stubGlobal("localStorage", storage);
  vi.stubGlobal("window", {
    Capacitor: {
      getPlatform: () => "ios",
      Plugins: { QueryOneNative: {
        secureSet: secureSetNative,
        secureGet: vi.fn().mockRejectedValue(new Error("Keychain locked")),
      } },
    },
  });
  await secureSet("token", "credential");
  expect(secureSetNative).toHaveBeenCalledWith({ key: "token", value: "credential" });
  expect(storage.setItem).not.toHaveBeenCalled();
  expect(await secureGet("token")).toBeNull();
  expect(storage.getItem).not.toHaveBeenCalled();
});

test("opening a session works with a bridge that has no notification capability", () => {
  vi.stubGlobal("window", { Capacitor: { Plugins: { QueryOneNative: {} } } });
  expect(() => setThreadOnScreen("/m/machine/s/thread")).not.toThrow();
});
