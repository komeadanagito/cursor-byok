//! Fits remote attachments to the server's per-message byte and pixel limits.
// The embedded client's image policy permits blob: URLs, not inline data: URLs.
export function imagePreviewBlob(base64: string) {
  const bytes = Uint8Array.from(atob(base64), (c) => c.charCodeAt(0));
  return new Blob([bytes], { type: "image/jpeg" });
}

export const MAX_IMAGES = 4;
const MAX_BYTES = 4 * 1024 * 1024;
const EDGE = 2000;

// randomUUID requires HTTPS; getRandomValues is also available on LAN HTTP.
export function imageId(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  bytes[6] = (bytes[6] & 0x0f) | 0x40;
  bytes[8] = (bytes[8] & 0x3f) | 0x80;
  const hex = Array.from(bytes, (n) => n.toString(16).padStart(2, "0")).join("");
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

async function prepareImage(file: File, budget: number): Promise<Blob> {
  if (!file.size || !["image/png", "image/jpeg", "image/webp", "image/gif"].includes(file.type)) {
    throw new Error("image_invalid");
  }
  if (file.size > 50 * 1024 * 1024) throw new Error("image_too_large");
  const bitmap = await createImageBitmap(file, { imageOrientation: "from-image" });
  try {
    const scale = Math.min(1, EDGE / Math.max(bitmap.width, bitmap.height));
    if (scale === 1 && file.size <= budget && ["image/png", "image/jpeg"].includes(file.type)) {
      return file;
    }
    const canvas = document.createElement("canvas");
    for (const ratio of [1, 0.75, 0.5]) {
      canvas.width = Math.max(1, Math.round(bitmap.width * scale * ratio));
      canvas.height = Math.max(1, Math.round(bitmap.height * scale * ratio));
      const ctx = canvas.getContext("2d");
      if (!ctx) throw new Error("image_invalid");
      ctx.imageSmoothingQuality = "high";
      ctx.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
      if (file.type !== "image/jpeg") {
        const png = await new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, "image/png"));
        if (png?.size && png.size <= budget) return png;
        ctx.globalCompositeOperation = "destination-over";
        ctx.fillStyle = "#fff";
        ctx.fillRect(0, 0, canvas.width, canvas.height);
      }
      for (const quality of [0.92, 0.8, 0.68]) {
        const jpg = await new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, "image/jpeg", quality));
        if (jpg?.size && jpg.size <= budget) return jpg;
      }
    }
    throw new Error("image_too_large");
  } finally {
    bitmap.close();
  }
}

export async function prepareImages(files: File[]): Promise<Blob[]> {
  if (files.length > MAX_IMAGES) throw new Error("image_too_large");
  const images: Blob[] = [];
  let remaining = MAX_BYTES;
  for (const file of files) {
    const image = await prepareImage(file, Math.floor(remaining / (files.length - images.length)));
    images.push(image);
    remaining -= image.size;
  }
  return images;
}
