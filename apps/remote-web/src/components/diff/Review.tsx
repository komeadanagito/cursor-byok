//! Displays searchable Git paths and line-numbered unified patches.
import { ChevronRight, FileCode2, Search } from "lucide-react";
import { LineNumber, selectCode, type Source } from "../layout/sourceComments";
import { code } from "../CodeLine";
import { useState, memo } from "react";
import type { GitFileStatus } from "~/lib/protocol";
import { useRemoteStore } from "~/transport/store";

export function Counts({ files }: { files: GitFileStatus[] }) {
  return (
    <span className="inline-flex shrink-0 gap-1 font-mono text-xs tabular-nums">
      <span className="text-diff-addition-foreground">+{files.reduce((n, f) => n + f.additions, 0)}</span>
      <span className="text-diff-deletion-foreground">−{files.reduce((n, f) => n + f.deletions, 0)}</span>
    </span>
  );
}

type Progress = { reviewed: Set<string>; toggle: (path: string) => void };
export function Mark({ path, progress }: { path: string; progress: Progress }) {
  const zh = useRemoteStore((s) => s.locale === "zh");
  const label = (zh ? "已查看：" : "Reviewed: ") + path;
  return (
    <input
      type="checkbox"
      className="size-3 shrink-0 cursor-pointer accent-foreground"
      checked={progress.reviewed.has(path)}
      aria-label={label}
      title={label}
      onChange={() => progress.toggle(path)}
    />
  );
}

function Folder({
  files,
  depth = 0,
  progress,
}: {
  files: GitFileStatus[];
  depth?: number;
  progress: Progress;
}) {
  const selected = useRemoteStore((s) => s.gitDiffPath);
  const load = useRemoteStore((s) => s.loadGitDiff);
  const groups = new Map<string, GitFileStatus[]>();
  const leaves: GitFileStatus[] = [];
  for (const file of files) {
    const parts = file.path.split("/");
    if (parts.length === depth + 1) {
      leaves.push(file);
      continue;
    }
    const name = parts[depth]!;
    if (!groups.has(name)) groups.set(name, []);
    groups.get(name)!.push(file);
  }
  return (
    <>
      {[...groups].map(([name, items]) => (
        <details key={name} open>
          <summary className="flex cursor-pointer items-center gap-1 rounded-md py-1 hover:bg-secondary">
            <ChevronRight className="size-3.5 transition-transform [details[open]>summary>&]:rotate-90" />
            {name}
          </summary>
          <div className="pl-2.5">
            <Folder progress={progress} files={items} depth={depth + 1} />
          </div>
        </details>
      ))}
      {leaves.map((f) => (
        <div key={f.path} className="flex items-center gap-1">
          <Mark path={f.path} progress={progress} />
          <button
            title={f.path}
            aria-pressed={selected === f.path}
            className="flex min-w-0 flex-1 cursor-pointer items-center gap-1 rounded-md px-1 py-1.5 text-left hover:bg-secondary aria-pressed:bg-secondary"
            onClick={() => void load(f.path)}
          >
            <FileCode2 className="size-3.5 shrink-0 text-muted-foreground" />
            <span className="flex-1 truncate">{f.path.split("/").pop()}</span>
            <Counts files={[f]} />
            <span className="text-[10px] text-muted-foreground">{f.status}</span>
          </button>
        </div>
      ))}
    </>
  );
}

export function FileTree({
  files,
  zh,
  progress,
}: {
  progress: Progress;
  files: GitFileStatus[];
  zh: boolean;
}) {
  const [q, setQ] = useState("");
  const results = files.filter((f) => f.path.toLowerCase().includes(q.trim().toLowerCase()));
  const load = useRemoteStore((s) => s.loadGitDiff);
  return (
    <aside className="flex min-h-0 w-[42%] max-w-72 shrink-0 flex-col border-l bg-card p-2 text-xs">
      <label className="flex items-center gap-1 rounded-md border px-2 py-1.5 focus-within:border-foreground/50">
        <Search size={13} />
        <input
          value={q}
          onChange={(e) => setQ(e.target.value)}
          className="min-w-0 flex-1 outline-none"
          placeholder={zh ? "搜索文件" : "Search files"}
        />
      </label>
      <button
        className="my-1 cursor-pointer rounded-md px-1 py-1.5 text-left font-medium hover:bg-secondary"
        onClick={() => void load(null)}
      >
        {zh ? files.length + " 个文件已更改" : files.length + " changed files"}{" "}
        <span className="text-muted-foreground">
          {progress.reviewed.size}/{files.length}
        </span>
      </button>
      <div className="min-h-0 overflow-auto">
        <Folder progress={progress} key={q} files={results} />
        {!results.length && (zh ? "没有匹配文件" : "No matching files")}
      </div>
    </aside>
  );
}

export const UnifiedDiffView = memo(function UnifiedDiffView({
  diff,
  zh,
  emptyLabel,
  path,
}: {
  path: string | null;
  diff: string;
  zh: boolean;
  emptyLabel: string;
}) {
  if (!diff.trim()) return <div className="m-auto text-xs text-muted-foreground">{emptyLabel}</div>;
  let file = path ?? "";
  let old = 0,
    next = 0,
    hunk = false;
  const lines = diff.split("\n");
  return (
    <div onMouseUp={selectCode} className="min-h-0 flex-1 select-text overflow-auto">
      <div className="w-max min-w-full font-mono text-[12px] leading-[21px] whitespace-pre">
        {lines.map((line, i) => {
          if (line.startsWith("diff --git ")) {
            old = next = 0;
            hunk = false;
            if (path) return null;
            file = line.split(" b/").pop() ?? "";
            return (
              <div key={i} className="border-y bg-muted px-3 py-1 font-sans font-medium">
                {line.split(" b/").pop()}
              </div>
            );
          }
          const match = /^@@ -(\d+)(?:,\d+)? \+(\d+)/.exec(line);
          if (match) {
            const gap = Number(match[2]) - (next || 1);
            old = Number(match[1]);
            next = Number(match[2]);
            hunk = true;
            return gap > 0 ? (
              <div
                key={i}
                className="mx-2 my-1 rounded bg-secondary px-3 py-1 font-sans text-muted-foreground"
              >
                {zh ? gap + " 行未修改" : gap + " unchanged lines"}
              </div>
            ) : null;
          }
          if (!line || (!hunk && /^(index |--- |\+\+\+ )/.test(line))) return null;
          const sign = line[0];
          if (!hunk || !["+", "-", " "].includes(sign!))
            return (
              <div key={i} className="px-3 text-muted-foreground">
                {line}
              </div>
            );
          const number = sign === "-" ? old : next;
          if (sign !== "+") old++;
          if (sign !== "-") next++;
          const source: Source = {
            kind: "diff",
            path: file,
            line: number,
            side: sign === "-" ? "old" : "new",
          };
          return (
            <div
              key={i}
              data-review-line={JSON.stringify(source)}
              className={sign === "+" ? "bg-diff-addition" : sign === "-" ? "bg-diff-deletion" : ""}
            >
              <LineNumber source={source} text={line.slice(1)} zh={zh} />
              <span
                className={
                  sign === "+"
                    ? "text-diff-addition-foreground"
                    : sign === "-"
                      ? "text-diff-deletion-foreground"
                      : ""
                }
              >
                {sign}{" "}
              </span>
              {code(line.slice(1), file)}
            </div>
          );
        })}
      </div>
    </div>
  );
});
