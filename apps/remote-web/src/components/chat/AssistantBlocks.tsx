//! Renders cursor-byok structured assistant prose blocks in T3 Code's editorial markdown style.
import { CheckIcon, CopyIcon } from "lucide-react";
import { memo, useState } from "react";

import { getCopy } from "~/lib/i18n";
import type { ProseBlock, ProseRun } from "~/lib/protocol";
import { cn } from "~/lib/utils";
import { useRemoteStore } from "~/transport/store";

function renderRuns(runs: ProseRun[] | undefined) {
  if (!runs?.length) return null;
  return runs.map((run, idx) => {
    if (run.style === "code") {
      return (
        <code
          key={idx}
          className="rounded-md border border-border/70 bg-code px-1.5 py-0.5 font-mono text-[0.84em] text-foreground"
        >
          {run.text}
        </code>
      );
    }
    if (run.style === "strong") {
      return (
        <strong key={idx} className="font-semibold text-foreground">
          {run.text}
        </strong>
      );
    }
    if (run.style === "em") {
      return (
        <em key={idx} className="italic">
          {run.text}
        </em>
      );
    }
    return <span key={idx}>{run.text}</span>;
  });
}

function CodeBlock({ text, lang }: { text: string; lang?: string }) {
  const locale = useRemoteStore((s) => s.locale);
  const copy = getCopy(locale);
  const [copied, setCopied] = useState(false);

  const handleCopy = async () => {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    } catch {
      // Ignore clipboard failures.
    }
  };

  return (
    <div className="group/code relative my-2.5 overflow-hidden rounded-[14px] border border-border bg-code">
      <div className="flex items-center justify-between border-b border-border/70 bg-foreground/[0.025] px-3 py-1.5 text-[11px] text-muted-foreground">
        <span className="font-mono lowercase">{lang || "code"}</span>
        <button
          type="button"
          onClick={() => void handleCopy()}
          className="inline-flex cursor-pointer items-center gap-1 rounded-md px-1.5 py-0.5 font-medium text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
        >
          {copied ? <CheckIcon className="size-3 text-success" /> : <CopyIcon className="size-3" />}
          <span>{copied ? copy.timeline.copied : copy.timeline.copy}</span>
        </button>
      </div>
      <pre className="overflow-x-auto px-3.5 py-3 font-mono text-[12.5px] leading-relaxed text-foreground/92">
        <code>{text}</code>
      </pre>
    </div>
  );
}

export const AssistantBlocks = memo(function AssistantBlocks({ blocks }: { blocks: ProseBlock[] }) {
  return (
    <div className="space-y-2.5 text-[14.5px] leading-[1.68] text-foreground/94 select-text">
      {blocks.map((item, idx) => {
        const kind = item.kind ?? item.type ?? "paragraph";

        if (kind === "code") {
          return <CodeBlock key={idx} text={item.text ?? ""} lang={item.lang} />;
        }

        if (kind === "heading") {
          return (
            <h3
              key={idx}
              className="pt-2 text-[15.5px] font-semibold tracking-[-0.02em] text-foreground first:pt-0"
            >
              {renderRuns(item.runs)}
            </h3>
          );
        }

        if (kind === "quote") {
          return (
            <blockquote
              key={idx}
              className="border-l-2 border-border pl-3.5 text-muted-foreground italic"
            >
              {renderRuns(item.runs)}
            </blockquote>
          );
        }

        if (kind === "item") {
          const depth = Math.min(item.depth ?? 0, 3);
          return (
            <div
              key={idx}
              className={cn(
                "flex items-baseline gap-2.5",
                depth === 1 && "pl-4",
                depth === 2 && "pl-8",
                depth >= 3 && "pl-12",
              )}
            >
              <span
                aria-hidden="true"
                className="shrink-0 font-mono text-xs text-muted-foreground/80 select-none"
              >
                {item.marker || "•"}
              </span>
              <div className="min-w-0 flex-1">{renderRuns(item.runs)}</div>
            </div>
          );
        }

        if (kind === "table" && item.rows?.length) {
          const [head, ...body] = item.rows;
          return (
            <div
              key={idx}
              className="my-2 overflow-x-auto rounded-[12px] border border-border bg-card"
            >
              <table className="w-full border-collapse text-left text-[13px]">
                <thead>
                  <tr className="border-b border-border bg-muted/60">
                    {(head ?? []).map((cell, cIdx) => (
                      <th key={cIdx} className="px-3 py-2 font-medium text-foreground">
                        {cell}
                      </th>
                    ))}
                  </tr>
                </thead>
                <tbody className="divide-y divide-border/70">
                  {body.map((row, rIdx) => (
                    <tr key={rIdx} className="hover:bg-muted/35">
                      {row.map((cell, cIdx) => (
                        <td
                          key={cIdx}
                          className="px-3 py-2 font-normal text-foreground/88 tabular-nums"
                        >
                          {cell}
                        </td>
                      ))}
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          );
        }

        return (
          <p key={idx} className="break-words whitespace-pre-wrap">
            {renderRuns(item.runs)}
          </p>
        );
      })}
    </div>
  );
});
