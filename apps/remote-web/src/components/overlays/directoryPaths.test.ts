//! Verifies that navigation uses the connected computer's paths, not the browser's OS.
import { expect, it } from "vitest";
import { breadcrumbs, childPath } from "./directoryPaths";

it("keeps the disk root absolute when navigating Windows from a phone", () => {
  expect(breadcrumbs("D:\\My Projects\\代码", "\\")).toEqual([
    { label: "D:\\", path: "D:\\" },
    { label: "My Projects", path: "D:\\My Projects" },
    { label: "代码", path: "D:\\My Projects\\代码" },
  ]);
  expect(childPath("D:\\", "Work", "\\")).toBe("D:\\Work");
});

it("preserves Unix filenames containing backslashes and avoids double root separators", () => {
  expect(childPath("/", "a\\b", "/")).toBe("/a\\b");
  expect(breadcrumbs("/a\\b/", "/")).toEqual([
    { label: "/", path: "/" },
    { label: "a\\b", path: "/a\\b" },
  ]);
});
