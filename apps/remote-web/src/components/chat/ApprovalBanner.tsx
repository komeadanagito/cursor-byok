//! T3 Code attached Liquid Glass approval & interactive question banner above the Composer.
import {
  CheckIcon,
  FilePenLineIcon,
  HelpCircleIcon,
  LayersIcon,
  SearchIcon,
  ShieldAlertIcon,
  TerminalIcon,
  WrenchIcon,
} from "lucide-react";
import { useState } from "react";

import { Button } from "~/components/ui/button";
import { Textarea } from "~/components/ui/primitives";
import { getCopy } from "~/lib/i18n";
import type { AskedItem, AskedQuestion } from "~/lib/protocol";
import { cn } from "~/lib/utils";
import { useRemoteStore } from "~/transport/store";

function askedIcon(kind: string) {
  switch (kind) {
    case "command":
      return <TerminalIcon className="size-4 text-warning" />;
    case "write":
    case "delete":
      return <FilePenLineIcon className="size-4 text-warning" />;
    case "web_search":
    case "web_fetch":
      return <SearchIcon className="size-4 text-info" />;
    case "plan":
      return <LayersIcon className="size-4 text-info" />;
    case "mcp":
      return <WrenchIcon className="size-4 text-warning" />;
    case "questions":
      return <HelpCircleIcon className="size-4 text-info" />;
    default:
      return <ShieldAlertIcon className="size-4 text-warning" />;
  }
}

function QuestionCard({
  item,
  agentLabel,
  onSubmit,
  busy,
}: {
  item: AskedItem;
  agentLabel: string;
  onSubmit: (verdict: unknown) => void;
  busy: boolean;
}) {
  const locale = useRemoteStore((s) => s.locale);
  const copy = getCopy(locale);
  const questions: AskedQuestion[] = item.list ?? [];
  const [answers, setAnswers] = useState<Record<string, { options: string[]; text: string }>>({});

  const toggleOption = (q: AskedQuestion, optId: string) => {
    setAnswers((prev) => {
      const cur = prev[q.id] ?? { options: [], text: "" };
      const exists = cur.options.includes(optId);
      const nextOpts = q.multiple
        ? exists
          ? cur.options.filter((id) => id !== optId)
          : [...cur.options, optId]
        : exists
          ? []
          : [optId];
      return { ...prev, [q.id]: { ...cur, options: nextOpts } };
    });
  };

  const setFreeform = (qId: string, text: string) => {
    setAnswers((prev) => {
      const cur = prev[qId] ?? { options: [], text: "" };
      return { ...prev, [qId]: { ...cur, text } };
    });
  };

  const hasAnyAnswer = questions.every((q) => {
    const a = answers[q.id];
    return a && (a.options.length > 0 || a.text.trim().length > 0);
  });

  const handleSubmit = () => {
    const formatted: Record<string, { options: string[]; text?: string }> = {};
    for (const q of questions) {
      const a = answers[q.id] ?? { options: [], text: "" };
      formatted[q.id] = {
        options: a.options,
        ...(a.text.trim() ? { text: a.text.trim() } : null),
      };
    }
    onSubmit({ answers: formatted });
  };

  return (
    <div className="space-y-3">
      <div className="flex items-center gap-2 text-sm font-semibold text-foreground">
        {askedIcon("questions")}
        <span>
          {agentLabel} {copy.approval.kinds.questions}
        </span>
      </div>

      <div className="space-y-3">
        {questions.map((q) => {
          const cur = answers[q.id] ?? { options: [], text: "" };
          return (
            <div key={q.id} className="space-y-2 rounded-[14px] border border-border/70 bg-background/60 p-3">
              <p className="text-xs font-medium text-foreground">{q.text}</p>
              <div className="flex flex-wrap gap-1.5">
                {q.options.map((opt) => {
                  const selected = cur.options.includes(opt.id);
                  return (
                    <button
                      key={opt.id}
                      type="button"
                      onClick={() => toggleOption(q, opt.id)}
                      className={cn(
                        "inline-flex cursor-pointer items-center gap-1.5 rounded-full border px-3 py-1 text-xs font-medium transition-colors",
                        selected
                          ? "border-primary bg-primary text-primary-foreground"
                          : "border-border bg-card text-foreground hover:bg-accent",
                      )}
                    >
                      {selected ? <CheckIcon className="size-3" /> : null}
                      <span>{opt.label}</span>
                    </button>
                  );
                })}
              </div>
              <Textarea
                rows={1}
                value={cur.text}
                onChange={(e) => setFreeform(q.id, e.target.value)}
                placeholder={copy.approval.freeform}
                className="min-h-8 py-1.5 text-xs"
              />
            </div>
          );
        })}
      </div>

      <div className="flex items-center justify-end gap-2">
        <Button size="sm-pill" variant="outline" disabled={busy} onClick={() => onSubmit("reject")}>
          {copy.approval.skip}
        </Button>
        <Button size="sm-pill" disabled={busy || !hasAnyAnswer} onClick={handleSubmit}>
          {copy.approval.answer}
        </Button>
      </div>
    </div>
  );
}

export function ApprovalBanner({
  asked,
  agent,
}: {
  asked: AskedItem[];
  agent?: string | null;
}) {
  const locale = useRemoteStore((s) => s.locale);
  const answerAsked = useRemoteStore((s) => s.answerAsked);
  const copy = getCopy(locale);
  const [busy, setBusy] = useState(false);

  if (!asked.length) return null;

  const [first, ...rest] = asked;
  const agentLabel = copy.agents[agent ?? "cursor"] ?? agent ?? "Agent";
  const kindTitle = copy.approval.kinds[first.kind] ?? copy.approval.kinds.unknown;
  const subjectText =
    first.kind === "switch_mode" && first.subject
      ? copy.modes[first.subject] ?? first.subject
      : first.subject;

  const submitVerdict = async (verdict: unknown) => {
    if (busy) return;
    setBusy(true);
    await answerAsked(first.id, verdict);
    setBusy(false);
  };

  return (
    <div
      data-composer-banner-surface="attached"
      className="composer-glass q-fade-up mb-2 rounded-[18px] p-3.5"
    >
      {first.kind === "questions" ? (
        <QuestionCard
          item={first}
          agentLabel={agentLabel}
          onSubmit={(v) => void submitVerdict(v)}
          busy={busy}
        />
      ) : (
        <div className="space-y-2.5">
          <div className="flex items-center justify-between gap-2">
            <div className="flex min-w-0 items-center gap-2 text-sm font-semibold text-foreground">
              {askedIcon(first.kind)}
              <span className="truncate">
                {agentLabel} {kindTitle}
              </span>
            </div>
            {rest.length > 0 ? (
              <span className="shrink-0 text-[11px] font-medium text-muted-foreground tabular-nums">
                +{rest.length}
              </span>
            ) : null}
          </div>

          {subjectText ? (
            <pre className="max-h-32 overflow-auto rounded-[12px] border border-border/80 bg-code px-3 py-2 font-mono text-xs leading-relaxed text-foreground/90 whitespace-pre-wrap break-all select-text">
              {subjectText}
            </pre>
          ) : null}

          {first.why ? (
            <p className="text-xs leading-relaxed text-muted-foreground">{first.why}</p>
          ) : null}

          {first.kind !== "unknown" ? (
            <div className="flex flex-wrap items-center justify-end gap-2 pt-0.5">
              <Button
                size="sm-pill"
                variant="outline"
                disabled={busy}
                onClick={() => void submitVerdict("reject")}
              >
                {copy.approval.reject}
              </Button>
              <Button
                size="sm-pill"
                variant="secondary"
                disabled={busy}
                onClick={() => void submitVerdict("always")}
              >
                {copy.approval.approveAlways}
              </Button>
              <Button
                size="sm-pill"
                disabled={busy}
                onClick={() => void submitVerdict("approve")}
              >
                {copy.approval.approve}
              </Button>
            </div>
          ) : null}
        </div>
      )}

      {rest.length > 0 ? (
        <p className="mt-2 border-t border-border/60 pt-2 text-[11px] text-muted-foreground">
          {copy.approval.more(rest.length)}
        </p>
      ) : null}
    </div>
  );
}
