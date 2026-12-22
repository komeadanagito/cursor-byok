//! Browses one connected computer's folders before registering the selected project.
import { ArrowUpIcon, ChevronRightIcon, FolderIcon, FolderPlusIcon, HouseIcon } from "lucide-react";
import { useEffect, useState } from "react";

import { Button } from "~/components/ui/button";
import { Input, Spinner } from "~/components/ui/primitives";
import { getCopy } from "~/lib/i18n";
import type { DirectoryPage } from "~/lib/protocol";
import { useRemoteStore } from "~/transport/store";
import { breadcrumbs, childPath } from "./directoryPaths";

export function DirectoryPicker() {
  const copy = getCopy(useRemoteStore((s) => s.locale)).addProjectDialog;
  const send = useRemoteStore((s) => s.sendCommand);
  const addProject = useRemoteStore((s) => s.addProject);
  const close = useRemoteStore((s) => s.setAddProjectOpen);
  const [request, setRequest] = useState<{ path?: string; after?: string }>({});
  const [page, setPage] = useState<DirectoryPage>();
  const [path, setPath] = useState("");
  const [loading, setLoading] = useState(true);
  const [failed, setFailed] = useState(false);
  const [adding, setAdding] = useState(false);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setFailed(false);
    void send({ type: "list_directories", ...request }).then((reply) => {
      if (cancelled) return;
      setLoading(false);
      if (reply.type !== "directories") {
        setFailed(true);
        return;
      }
      setPath(reply.path);
      setPage((prev) => request.after && prev?.path === reply.path
        ? { ...reply, names: [...prev.names, ...reply.names] }
        : reply);
    });
    return () => { cancelled = true; };
  }, [request, send]);

  const parts = page ? breadcrumbs(page.path, page.separator) : [];
  const parent = parts.at(-2);
  const navigate = (path?: string) => setRequest({ path });
  const busy = loading || adding;
  const submit = async () => {
    if (!path.trim() || busy) return;
    setAdding(true);
    await addProject(path);
    setAdding(false);
  };

  return (
    <div className="flex min-h-0 flex-col gap-3 overflow-y-auto p-4 sm:p-5">
      <form className="flex shrink-0 gap-2" onSubmit={(e) => {
        e.preventDefault();
        if (!busy && path.trim()) navigate(path);
      }}>
        <Input
          value={path}
          aria-label={copy.path}
          disabled={busy}
          spellCheck={false}
          autoCapitalize="none"
          autoComplete="off"
          onChange={(e) => setPath(e.target.value)}
          placeholder={copy.placeholder}
          className="min-w-0 font-mono max-sm:h-10 sm:text-xs"
        />
        <Button type="submit" variant="outline" size="lg" className="max-sm:h-10" disabled={!path.trim() || busy}>{copy.go}</Button>
      </form>
      <div className="flex shrink-0 items-center gap-1">
        <Button variant="ghost-muted" size="icon-pill" className="max-sm:size-10" aria-label={copy.home} title={copy.home} disabled={busy} onClick={() => navigate()}>
          <HouseIcon />
        </Button>
        <Button variant="ghost-muted" size="icon-pill" className="max-sm:size-10" aria-label={copy.parent} title={copy.parent} disabled={!parent || busy} onClick={() => navigate(parent?.path)}>
          <ArrowUpIcon />
        </Button>
        {page && page.roots.length > 1 && (
          <select className="h-10 rounded-xl bg-muted px-2 text-base sm:h-8 sm:text-xs" aria-label={copy.drive} value={parts[0].path} disabled={busy} onChange={(e) => navigate(e.target.value)}>
            {page.roots.map((root) => <option key={root}>{root}</option>)}
          </select>
        )}
        <nav aria-label={copy.path} className="flex min-w-0 items-center overflow-x-auto">
          {parts.map((part, i) => (
            <Button key={part.path} variant="ghost" size="sm" title={part.path} className="max-sm:h-10" disabled={busy} onClick={() => navigate(part.path)}>
              {i > 0 && <ChevronRightIcon className="size-3 text-muted-foreground" />}
              <span className="max-w-40 truncate">{part.label}</span>
            </Button>
          ))}
        </nav>
      </div>
      <div key={page?.path} aria-busy={loading} className="h-[min(36dvh,320px)] min-h-20 overflow-y-auto overscroll-contain rounded-2xl border border-border bg-card p-1.5">
        {failed && <p role="alert" className="p-3 text-center text-xs text-destructive">{copy.unavailable}</p>}
        {loading && !request.after ? <div className="grid h-full place-items-center"><Spinner /></div> : page && (
          <>
            {page.names.length === 0 && <p className="p-4 text-center text-sm text-muted-foreground">{copy.empty}</p>}
            {page.names.map((name) => (
              <Button
                key={name}
                className="h-10 w-full justify-start gap-2 rounded-xl px-2.5 font-normal sm:h-9"
                variant="ghost"
                title={name}
                disabled={busy}
                onClick={() => navigate(childPath(page.path, name, page.separator))}
              >
                <FolderIcon className="text-muted-foreground" />
                <span className="truncate">{name}</span>
                <ChevronRightIcon className="ml-auto size-3.5 text-muted-foreground" />
              </Button>
            ))}
            {page.next && (
              <Button className="h-10 w-full" variant="ghost-muted" disabled={busy} onClick={() => setRequest({ path: page.path, after: page.next! })}>
                {loading ? <Spinner /> : copy.more}
              </Button>
            )}
          </>
        )}
      </div>
      <div className="flex shrink-0 justify-end gap-2">
        <Button variant="outline" size="pill" className="max-sm:h-10" onClick={() => close(false)}>{copy.cancel}</Button>
        <Button size="pill" className="max-sm:h-10" disabled={!path.trim() || busy} onClick={() => void submit()}>
          {adding ? <Spinner /> : <FolderPlusIcon className="size-3.5" />}
          {copy.submit}
        </Button>
      </div>
    </div>
  );
}
