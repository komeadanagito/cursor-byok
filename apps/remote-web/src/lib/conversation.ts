//! Carries visible conversation text into a new draft without sharing provider or Git state.
import type { TranscriptRow } from "./protocol";

export const contextDivider="\n\n--- Conversation branch · prior messages ---\n";

export function conversationText(rows: TranscriptRow[]) {
  const messages:string[]=[];
  let left=24000;
  for(let i=rows.length-1;i>=0 && left>0;i--){
    const row=rows[i];
    if(row.kind!=="human"&&row.kind!=="assistant")continue;
    const body=row.text||row.blocks?.map(b=>b.text||b.runs?.map(r=>r.text).join("")||b.rows?.map(r=>r.join(" | ")).join("\n")).join("\n");
    if(!body?.trim())continue;
    const message=(row.kind==="human"?"User":"Assistant")+": "+body.trim();
    if(message.length>left){
      messages.unshift("…"+message.slice(-left).replace(/^[\uDC00-\uDFFF]/,""));
      break;
    }
    messages.unshift(message);
    left-=message.length+2;
  }
  return messages.join("\n\n");
}

// Stable across devices and history reloads, even when the same passage is reviewed twice.
export function reviewReference(id: string) {
  return `[✎ ${id.slice(0, 8)}]`;
}
