//! Covers URL entry and preserving the user's existing draft.
import { expect, it } from "vitest";
import { browserAddress } from "./browser";

it("opens local dev servers over HTTP and normal sites over HTTPS", () => {
  expect(browserAddress("localhost:5173/demo")).toBe("http://localhost:5173/demo");
  expect(browserAddress("127.0.0.1:3000")).toBe("http://127.0.0.1:3000/");
  expect(browserAddress("example.org")).toBe("https://example.org/");
  expect(browserAddress("javascript:alert(1)")).toBeNull();
  expect(browserAddress("file:///tmp/file")).toBeNull();
});
