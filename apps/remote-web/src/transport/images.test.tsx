//! Exercises image delivery and image-only messages without a secure browser context.
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { MessagesTimeline } from "~/components/chat/MessagesTimeline";
import { imagePreviewBlob } from "./images";
import { useRemoteStore } from "./store";

vi.mock("~/lib/theme", () => ({ readStoredTheme: () => "auto", applyThemeToDom: () => "light" }));
const send = vi.fn(async (_cmd: Record<string, unknown>) => ({ type: "done" as const }));
it("decodes JPEG previews into blobs allowed by the embedded client's image policy", async () => {
  const blob = imagePreviewBlob("/9j/2Q==");
  expect(blob.type).toBe("image/jpeg");
  expect([...new Uint8Array(await blob.arrayBuffer())]).toEqual([255, 216, 255, 217]);
});

const toast = vi.fn();
const place = { kind: "session", session: "codex:test", agent: "codex" } as const;
const file = (type = "image/png") => new File(["test"], "photo", { type });

beforeEach(() => {
  vi.stubGlobal("crypto", { getRandomValues: crypto.getRandomValues.bind(crypto) });
  useRemoteStore.setState({ place, rows: [], locale: "en", sendCommand: send, toast });
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

it("uploads an image-only message with a server-readable UUID over plain LAN HTTP", async () => {
  const close = vi.fn();
  vi.stubGlobal("createImageBitmap", async () => ({ width: 16, height: 8, close }));
  expect(await useRemoteStore.getState().sendPrompt("", [file()])).toBe(true);
  const [chunk, prompt] = send.mock.calls.map(([cmd]) => cmd);
  expect(chunk.id).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
  expect(prompt).toEqual({ type: "send", text: "", images: [chunk.id] });
  expect(useRemoteStore.getState().rows[0]).toMatchObject({ images: 1, text: "" });
});

it("fits large WebP screenshots to the PNG/JPEG upload contract before chunking", async () => {
  const close = vi.fn();
  vi.stubGlobal("createImageBitmap", async () => ({ width: 3000, height: 6000, close }));
  const canvas = {
    width: 0, height: 0,
    getContext: () => ({ drawImage: vi.fn(), fillRect: vi.fn() }),
    toBlob: (callback: BlobCallback, type: string) => callback(new Blob([new Uint8Array(98305)], { type })),
  };
  vi.stubGlobal("document", { createElement: () => canvas });
  expect(await useRemoteStore.getState().sendPrompt("hello", [file("image/webp")])).toBe(true);
  expect(canvas).toMatchObject({ width: 1000, height: 2000 });
  expect(close).toHaveBeenCalled();
  expect(send.mock.calls[0][0]).toMatchObject({ mimeType: "image/png", offset: 0, final: false });
  expect(send.mock.calls[1][0]).toMatchObject({ offset: 98304, final: true });
});

it("does not stage images into another conversation if the thread changes during decoding", async () => {
  const photo = file();
  const read = photo.arrayBuffer.bind(photo);
  photo.arrayBuffer = async () => {
    useRemoteStore.setState({ place: { ...place, session: "codex:other" } });
    return read();
  };
  vi.stubGlobal("createImageBitmap", async () => ({ width: 16, height: 8, close: vi.fn() }));
  expect(await useRemoteStore.getState().sendPrompt("private", [photo])).toBe(false);
  expect(send).not.toHaveBeenCalled();
});

it("rejects excess images without silently sending a partial message", async () => {
  expect(await useRemoteStore.getState().sendPrompt("", Array(5).fill(file()))).toBe(false);
  expect(send).not.toHaveBeenCalled();
  expect(toast).toHaveBeenCalledWith(expect.stringContaining("4 MiB"), "error");
});

function renderConversation(row: { images: number; text?: string; imageIds?: string[] }) {
  // Zustand uses the initial snapshot, not the live state, for server rendering.
  const snapshot = useRemoteStore.getInitialState();
  const { rows, locale } = snapshot;
  snapshot.rows = [{ key: "a", kind: "human", ...row }];
  snapshot.locale = "en";
  try {
    return renderToStaticMarkup(<MessagesTimeline />);
  } finally {
    Object.assign(snapshot, { rows, locale });
  }
}

it("offers a numbered preview for each embedded image without putting payloads in the chat markup", () => {
  const html = renderConversation({ text: "look", images: 2, imageIds: ["a", "b"] });
  expect(html).toContain("look");
  expect(html).toContain("View image 1");
  expect(html).toContain("View image 2");
  expect(html).not.toContain("base64,");
});

it("keeps the image count visible in history when only attachment metadata survived", () => {
  const html = renderConversation({ images: 2 });
  expect(html).toContain("2 images");
  expect(html).not.toContain("View image");
  expect(html).not.toContain(">Copy<");
});

it("loads desktop attachments automatically but leaves network previews on demand", () => {
  const row = { images: 1, imageIds: ["one"] };
  expect(renderConversation(row)).not.toContain('aria-busy="true"');
  vi.stubGlobal("window", { location: { pathname: "/__byok-api__/api/remote/agent/index.html" } });
  expect(renderConversation(row)).toContain('aria-busy="true"');
});

it("sends element references only with their draft and restores them after refusal", async () => {
  const key="session:codex:test";
  const text="edit ⟦DOM Path: #app > a:nth-of-type(2)⟧ then ⟦DOM Path: button#save⟧";
  const refused=vi.fn(async()=>({type:"refused" as const,code:"offline"}));
  useRemoteStore.setState({sendCommand:refused});
  expect(await useRemoteStore.getState().sendPrompt(text)).toBe(false);
  expect(refused).toHaveBeenCalledWith({type:"send",text});
  expect(useRemoteStore.getState().draftTextByKey[key]).toBe(text);
  useRemoteStore.setState({sendCommand:send});
  expect(await useRemoteStore.getState().sendPrompt(text)).toBe(true);
  expect(useRemoteStore.getState().draftTextByKey[key]).toBe("");
  const html=renderConversation({images:0,text:useRemoteStore.getState().rows[0].text??""});
  expect(html).toContain("&lt;a&gt;");
  expect(html).toContain("&lt;button&gt;");
});
