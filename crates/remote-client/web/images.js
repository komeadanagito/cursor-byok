//! Resizes pasted screenshots with T3's canvas pipeline and transfers them over the paired socket.
import { copy, locale } from "./copy.js";
import { h, icon } from "./dom.js";
import {
  IMAGE_DIMENSIONS_HEADER_BYTES, createCanvas, downscalableImageMimeType, encodeCanvasOnThisThread,
  fitImageAttachmentSize, readImageColorSpace, readImageDimensions,
} from "./image-codec.js";

const CHUNK = 96 * 1024;
const MAX_BYTES = 4 * 1024 * 1024;
const MAX_FILES = 4;
const MAX_SOURCE = 50 * 1024 * 1024;
const failed = code => ({type:"refused",code});
export const imageWords = locale === "pt-BR" ? {
  add:"Adicionar imagens", remove:"Remover imagem", drop:"Solte para anexar imagens", preparing:"Preparando imagens…", sending:"Enviando imagens…",
  count:n => n === 1 ? "1 imagem" : n + " imagens",
} : locale === "zh-CN" ? {
  add:"添加图片", remove:"移除图片", drop:"松开以添加图片", preparing:"正在处理图片…", sending:"正在发送图片…",
  count:n => n + " 张图片",
} : {
  add:"Add images", remove:"Remove image", drop:"Drop to attach images", preparing:"Preparing images…", sending:"Sending images…",
  count:n => n === 1 ? "1 image" : n + " images",
};

function encode(bytes) {
  let binary = "";
  for (let i=0; i<bytes.length; i+=8192) binary += String.fromCharCode(...bytes.subarray(i,i+8192));
  return btoa(binary);
}

export async function sendWithImages(photos, text, request, active) {
  if (photos.length > MAX_FILES || photos.reduce((sum,file) => sum+file.size,0) > MAX_BYTES) return failed("image_too_large");
  if (photos.some(file => !file.size || !downscalableImageMimeType(file.type))) return failed("image_invalid");
  const ids = photos.map(() => crypto.randomUUID());
  const command = ids.length ? {type:"send",text,images:ids} : {type:"send",text};
  if (new TextEncoder().encode(JSON.stringify({command})).length > 256*1024) return failed("message_too_large");
  const started = [];
  try {
    for (const [i,file] of photos.entries()) {
      const bytes = new Uint8Array(await file.arrayBuffer());
      const id = ids[i];
      for (let offset=0; offset<bytes.length; offset+=CHUNK) {
        if (!active()) return failed("gone");
        if (offset === 0) started.push(id);
        const data = encode(bytes.subarray(offset,offset+CHUNK));
        const reply = await request({type:"image_chunk",id,offset,mimeType:file.type,data,final:offset+CHUNK>=bytes.length});
        if (reply.type !== "done") return reply;
      }
    }
    if (!active()) return failed("gone");
    const reply = await request(command);
    if (reply.type === "done") started.length = 0;
    return reply;
  } catch {
    return failed("image_invalid");
  } finally {
    // Successful sends consume the staging area. Discard partial uploads on any other exit.
    await Promise.allSettled(started.map(id => request({type:"image_cancel",id})));
  }
}

// T3 imageCompression.ts quality and scale steps. Re-encoding also removes
// the camera's EXIF metadata before a photo ever reaches the relay.
export async function prepareImage(file, remaining) {
  if (file.size > MAX_SOURCE || remaining <= 0) throw failed("image_too_large");
  if (!downscalableImageMimeType(file.type) && file.type !== "image/webp") throw failed("image_invalid");
  const header = new Uint8Array(await file.slice(0,IMAGE_DIMENSIONS_HEADER_BYTES).arrayBuffer());
  const size = readImageDimensions(header);
  if (!size) throw failed("image_invalid");
  if (size.width * size.height > 64_000_000) throw failed("image_too_large");
  const bitmap = await createImageBitmap(file,{imageOrientation:"from-image"});
  try {
    const fitted = fitImageAttachmentSize(bitmap) ?? bitmap;
    const space = await readImageColorSpace(file);
    for (const scale of [1,0.75,0.55]) {
      const width = Math.max(1,Math.round(fitted.width*scale));
      const height = Math.max(1,Math.round(fitted.height*scale));
      const surface = createCanvas(width,height,space);
      if (!surface) throw failed("image_invalid");
      const {context,canvas} = surface;
      context.imageSmoothingQuality = "high";
      context.drawImage(bitmap,0,0,width,height);
      if (file.type !== "image/jpeg") {
        const png = await encodeCanvasOnThisThread(canvas,space,1,"image/png");
        if (png && png.size <= remaining) return png;
        context.globalCompositeOperation = "destination-over";
        context.fillStyle = "#fff";
        context.fillRect(0,0,width,height);
      }
      for (const quality of [0.92,0.85,0.78,0.68]) {
        const jpg = await encodeCanvasOnThisThread(canvas,space,quality,"image/jpeg");
        if (jpg && jpg.size <= remaining) return jpg;
      }
    }
    throw failed("image_too_large");
  } finally {
    bitmap.close();
  }
}

/** Each object URL lives only as long as its unsent screenshot in this tab. */
export class ImageDrafts {
  #drafts = new Map();

  list(key) { return this.#drafts.get(key) ?? []; }

  remaining(key) {
    return MAX_BYTES - this.list(key).reduce((sum,p) => sum + p.blob.size,0);
  }

  add(key, blob) {
    if (this.list(key).length >= MAX_FILES || blob.size > this.remaining(key)) throw failed("image_too_large");
    const used = [...this.#drafts.values()].flat().reduce((sum,item)=>sum+item.blob.size,0);
    if (used + blob.size > 4 * MAX_BYTES) throw failed("image_busy");
    this.#drafts.set(key,[...this.list(key),{blob, url:URL.createObjectURL(blob)}]);
  }

  remove(key,item) {
    const items = this.list(key).filter(p => p !== item);
    URL.revokeObjectURL(item.url);
    if (items.length) this.#drafts.set(key,items);
    else this.#drafts.delete(key);
  }

  async send(key, text, request, active) {
    const sent = this.list(key);
    const reply = await sendWithImages(sent.map(p=>p.blob),text,request,active);
    if (reply.type === "done") for (const item of sent) this.remove(key,item);
    return reply;
  }

  clear() {
    for (const entries of this.#drafts.values()) for (const item of entries) URL.revokeObjectURL(item.url);
    this.#drafts.clear();
  }
}

export function imageTray({ root, form, composer, openSheet, inform }) {
  const drafts = new ImageDrafts();
  const input = h("input",{ type:"file", multiple:true, accept:"image/png,image/jpeg,image/webp", hidden:true });
  form.append(input);
  let key = null;
  let agent = null;
  let processing = null;
  let transmitting = null;
  let pickTarget = null;

  function draw() {
    const items = drafts.list(key);
    const busy = key && (processing === key || transmitting === key);
    root.hidden = !items.length && !busy;
    composer.attachments(items.length,Boolean(busy));
    root.replaceChildren(...items.map((item,index) => {
      const title = imageWords.count(1) + " · " + (index+1) + "/" + items.length;
      const open = () => openSheet(title,h("img",{class:"file-image",src:item.url,alt:title}));
      return h("div",{class:"image-thumb"},
        h("button",{type:"button",onclick:open},h("img",{src:item.url,alt:title})),
        h("button",{type:"button",disabled:busy,"aria-label":imageWords.remove + " " + (index+1),
          onclick:()=>{drafts.remove(key,item); draw(); composer.field.focus();}},icon("cross")));
    }));
    if (busy) root.append(h("small",{role:"status"},processing === key ? imageWords.preparing : imageWords.sending));
  }

  function available() {
    if (!key || !["codex","claude_code","antigravity"].includes(agent)) {
      inform(copy.refused.image_unsupported);
      return false;
    }
    if (processing || transmitting) {
      inform(copy.refused.image_busy);
      return false;
    }
    return true;
  }

  async function add(files) {
    if (!available() || !files.length) return;
    const target = key;
    if (files.length + drafts.list(key).length > MAX_FILES) return inform(copy.refused.image_too_large);
    processing = target;
    draw();
    try {
      for (const file of files) {
        const image = await prepareImage(file,drafts.remaining(target));
        if (processing !== target) return;
        drafts.add(target,image);
      }
    } catch (error) {
      if (processing === target) inform(copy.refused[error.code] || copy.refused.image_invalid);
    } finally {
      if (processing === target) {
        processing = null;
        draw();
      }
    }
  }

  input.addEventListener("change",() => {
    const files = [...input.files];
    input.value = "";
    if (pickTarget === key) void add(files);
  });
  form.addEventListener("paste",event => {
    const files = [...(event.clipboardData?.files ?? [])].filter(file => file.type.startsWith("image/"));
    if (!files.length) return;
    event.preventDefault();
    void add(files);
  });
  const drop = h("div",{class:"image-drop",hidden:true},icon("plus"),imageWords.drop);
  form.append(drop);
  form.addEventListener("dragover",event => {
    if (!event.dataTransfer.types.includes("Files")) return;
    event.preventDefault();
    drop.hidden = false;
  });
  form.addEventListener("dragleave",event => {
    if (!form.contains(event.relatedTarget)) drop.hidden = true;
  });
  form.addEventListener("drop",event => {
    drop.hidden = true;
    if (!event.dataTransfer.files.length) return;
    event.preventDefault();
    void add([...event.dataTransfer.files]);
  });

  return {
    get count() { return drafts.list(key).length; },
    pick() {
      if (!available()) return;
      pickTarget = key;
      input.click();
    },
    update(place, nextAgent) {
      const next = place?.session ?? (place?.draft ? JSON.stringify([place.draft, nextAgent]) : null);
      if (key === next && agent === nextAgent) return;
      key = next;
      agent = nextAgent;
      draw();
    },
    async send(text,request,active) {
      const target = key;
      if (drafts.list(key).length) {
        transmitting = target;
        draw();
      }
      const result = await drafts.send(target,text,request,active);
      if (transmitting === target) {
        transmitting = null;
        draw();
      }
      return result;
    },
    clear() {
      processing = transmitting = key = pickTarget = null;
      drafts.clear();
      input.value = "";
      drop.hidden = true;
      draw();
    },
  };
}
