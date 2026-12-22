//! Checks project image discovery and exact directory selection on paired hosts.
import { expect, it, vi } from "vitest";
import { useRemoteStore } from "./store";

vi.mock("~/lib/theme", () => ({ readStoredTheme: () => "auto", applyThemeToDom: () => "light" }));

it("shows the connected host's image files in @ search", async () => {
  const entries = [{ path: "images/example.png", kind: "file" }];
  useRemoteStore.setState({ sendCommand: vi.fn().mockResolvedValue({ type: "project_files", entries }) });
  expect(await useRemoteStore.getState().searchProjectFiles("example")).toEqual(entries);
});

it("does not switch to a different folder when the selected name ends with a space", async () => {
  const sendCommand = vi.fn().mockResolvedValue({ type: "refused" });
  useRemoteStore.setState({ sendCommand });
  await useRemoteStore.getState().addProject("/tmp/my project ");
  expect(sendCommand).toHaveBeenCalledWith({ type: "add_project", path: "/tmp/my project " });
});
