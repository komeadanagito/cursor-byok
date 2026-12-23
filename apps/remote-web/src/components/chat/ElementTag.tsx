//! Renders DOM selectors and comment references as compact inline tags.
import { MessageSquareQuote, SquareMousePointer } from "lucide-react";

export function ElementTag({
  path,
  remove,
}: {
  path: string;
  remove?: () => void;
}) {
  const review = path.startsWith("[✎ ");
  const label = review
    ? path.replace(/^\[✎ [a-f0-9]{8}\] (?:> )?/, "")
    : path.slice("⟦DOM Path: ".length, -1);
  const tag =
    label
      .split(" > ")
      .pop()
      ?.match(/^[\w-]+/)?.[0] ?? "element";
  const content = review ? (
    <>
      <MessageSquareQuote size={14} />
      <span className="max-w-40 truncate font-sans">{label}</span>
    </>
  ) : (
    <>
      <SquareMousePointer size={14} />
      {"<" + tag + ">"}
    </>
  );
  const style =
    "mr-1 inline-flex items-center gap-1 rounded-md bg-blue-500/15 px-1.5 py-0.5 align-middle font-mono text-xs font-medium text-blue-700 dark:text-blue-300";
  return remove ? (
    <button
      type="button"
      title={review ? path : label}
      onClick={remove}
      className={style + " cursor-pointer hover:bg-blue-500/25"}
    >
      {content}
    </button>
  ) : (
    <span title={review ? path : label} className={style}>
      {content}
    </span>
  );
}

export const elementPattern =
  /(⟦DOM Path: [^⟧\r\n]+⟧|\[✎ [a-f0-9]{8}\] [^\r\n]+)/g;

export function UserText({ text }: { text?: string | null }) {
  if (!text) return null;
  return (
    <>
      {text
        .split(elementPattern)
        .map((part, i) => (i % 2 ? <ElementTag key={i} path={part} /> : part))}
    </>
  );
}
