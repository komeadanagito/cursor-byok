//! Supplies localized labels and elapsed times for the shared phone and desktop timeline.
import { copy, locale } from "./copy.js";

// T3 AgentElapsed.tsx switches to hours and minutes for long turns.
export function formatElapsedSeconds(totalSeconds, language = locale) {
  const zh = language === "zh-CN", pt = language === "pt-BR";
  const seconds = Math.max(0, Math.floor(totalSeconds));
  const minutes = Math.floor(seconds / 60);
  if (minutes === 0) return zh ? `${seconds} 秒` : pt ? `${seconds} s` : `${seconds}s`;
  const hours = Math.floor(minutes / 60);
  if (hours === 0) {
    const tail = String(seconds % 60).padStart(2, "0");
    return zh ? `${minutes} 分 ${tail} 秒` : pt ? `${minutes} min ${tail} s` : `${minutes}m ${tail}s`;
  }
  const tail = String(minutes % 60).padStart(2, "0");
  return zh ? `${hours} 小时 ${tail} 分` : pt ? `${hours} h ${tail} min` : `${hours}h ${tail}m`;
}

export const words = locale === "pt-BR" ? {
  code: "Copiar código",
  command: "Copiar comando",
  output: "Copiar saída",
  wrap: "Quebrar linhas",
  reasoning: count => count === 1 ? "1 etapa de raciocínio" : `${count} etapas de raciocínio`,
  files: count => count === 1 ? "1 arquivo" : `${count} arquivos`,
  changes: (add, del) => `${add === 1 ? "1 linha adicionada" : add + " linhas adicionadas"}, ${del === 1 ? "1 linha removida" : del + " linhas removidas"}`,
} : locale === "zh-CN" ? {
  code: "复制代码",
  command: "复制命令",
  output: "复制输出",
  wrap: "自动换行",
  reasoning: count => `${count} 段思考`,
  files: count => `${count} 个文件`,
  changes: (add, del) => `新增 ${add} 行，删除 ${del} 行`,
} : {
  code: "Copy code",
  command: "Copy command",
  output: "Copy output",
  wrap: "Wrap",
  reasoning: count => `${count} reasoning steps`,
  files: count => count === 1 ? "1 file" : `${count} files`,
  changes: (add, del) => `${add} additions, ${del} deletions`,
};

// The command itself remains intact for copying. T3 commandLabel.ts makes invisible bytes legible.
const CONTROL_CHARACTERS = /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]/gu;

function withVisibleControlCharacters(text) {
  return text.replace(CONTROL_CHARACTERS, (character) =>
    character === "\u007f" ? "␡" : String.fromCharCode(0x2400 + character.charCodeAt(0)),
  );
}

export function workEntryDisplayLabel(tool) {
  const { title = "", command } = tool;
  if (command?.trim() && (!title || title === "Run")) return withVisibleControlCharacters(command.trim());
  return Object.hasOwn(copy.tools, title) ? copy.tools[title] : withVisibleControlCharacters(title);
}

const singular = locale === "pt-BR"
  ? { read: " arquivo", searched: " vez", ran: " comando", used: " ferramenta" }
  : { read: " file", searched: " time", ran: " command", used: " tool" };

export function tallyParts(name, count) {
  const [prefix, suffix] = copy.tally[name];
  return [prefix, locale !== "zh-CN" && count === 1 ? singular[name] : suffix];
}
