//! Liquid Glass workspace dialogs: AddProject, Handoff, Checkpoints, FilePreview, and Settings.
import {
  FolderPlusIcon,
  GlobeIcon,
  MoonIcon,
  RefreshCwIcon,
  RotateCcwIcon,
  SunIcon,
  SunMoonIcon,
  UnlinkIcon,
} from "lucide-react";
import { useEffect, useState } from "react";

import { AgentIcon } from "~/components/brand/AgentIcon";
import { Button } from "~/components/ui/button";
import { Dialog, DialogHeader, DialogPopup } from "~/components/ui/dialog";
import { Input, Spinner, Textarea } from "~/components/ui/primitives";
import { getCopy, type Locale } from "~/lib/i18n";
import { projectAgents, workspaceOfSession } from "~/lib/protocol";
import type { ThemePreference } from "~/lib/theme";
import { cn } from "~/lib/utils";
import { isDesktopEmbed, resolveUrl } from "~/transport/link";
import { activeConnectionTarget, activeDeviceToken, useRemoteStore } from "~/transport/store";

export function AddProjectDialog() {
  const open = useRemoteStore((s) => s.addProjectOpen);
  const setOpen = useRemoteStore((s) => s.setAddProjectOpen);
  const locale = useRemoteStore((s) => s.locale);
  const addProject = useRemoteStore((s) => s.addProject);
  const copy = getCopy(locale);

  const [path, setPath] = useState("");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (open) setPath("");
  }, [open]);

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!path.trim() || busy) return;
    setBusy(true);
    await addProject(path);
    setBusy(false);
  };

  return (
    <Dialog open={open} onOpenChange={setOpen}>
      <DialogPopup size="sm">
        <DialogHeader
          title={copy.addProjectDialog.title}
          description={copy.addProjectDialog.desc}
        />
        <form onSubmit={(e) => void submit(e)} className="space-y-4 p-5">
          <Input
            autoFocus
            value={path}
            onChange={(e) => setPath(e.target.value)}
            placeholder={copy.addProjectDialog.placeholder}
            className="font-mono text-xs"
          />
          <div className="flex items-center justify-end gap-2">
            <Button variant="outline" size="pill" onClick={() => setOpen(false)}>
              {copy.addProjectDialog.cancel}
            </Button>
            <Button type="submit" size="pill" disabled={!path.trim() || busy}>
              <FolderPlusIcon className="size-3.5" />
              <span>{copy.addProjectDialog.submit}</span>
            </Button>
          </div>
        </form>
      </DialogPopup>
    </Dialog>
  );
}

export function HandoffDialog() {
  const open = useRemoteStore((s) => s.handoffOpen);
  const setOpen = useRemoteStore((s) => s.setHandoffOpen);
  const overview = useRemoteStore((s) => s.overview);
  const place = useRemoteStore((s) => s.place);
  const chat = useRemoteStore((s) => s.chat);
  const locale = useRemoteStore((s) => s.locale);
  const runHandoff = useRemoteStore((s) => s.runHandoff);
  const copy = getCopy(locale);

  const workspace =
    place?.kind === "session"
      ? workspaceOfSession(overview, place.session)
      : place?.kind === "draft"
        ? overview?.workspaces.find((w) => w.id === place.workspace) ?? null
        : null;
  const targets = projectAgents(overview, workspace?.id);
  const currentAgent = chat?.agent ?? place?.agent ?? "cursor";

  const [selected, setSelected] = useState("");
  const [note, setNote] = useState("");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (open) {
      setSelected(targets.find((id) => id !== currentAgent) ?? targets[0] ?? "");
      setNote("");
    }
  }, [open]);

  const submit = async (execute: boolean) => {
    if (!selected || busy) return;
    setBusy(true);
    await runHandoff(selected, note, execute);
    setBusy(false);
  };

  return (
    <Dialog open={open} onOpenChange={setOpen}>
      <DialogPopup size="sm">
        <DialogHeader title={copy.handoff.title} description={copy.handoff.desc} />
        <div className="space-y-4 p-5">
          {targets.length === 0 ? (
            <p className="text-xs text-muted-foreground">{copy.handoff.noTargets}</p>
          ) : (
            <>
              <div className="flex flex-wrap gap-2">
                {targets.map((id) => {
                  const active = selected === id;
                  return (
                    <button
                      key={id}
                      type="button"
                      onClick={() => setSelected(id)}
                      className={cn(
                        "inline-flex cursor-pointer items-center gap-2 rounded-full border px-3.5 py-1.5 text-xs font-medium transition-all",
                        active
                          ? "border-primary bg-primary text-primary-foreground"
                          : "border-border bg-card text-foreground hover:bg-accent",
                      )}
                    >
                      <AgentIcon agent={id} className={cn(active && "text-current")} />
                      <span>{copy.agents[id] ?? id}</span>
                    </button>
                  );
                })}
              </div>
              <Textarea
                rows={3}
                value={note}
                onChange={(e) => setNote(e.target.value)}
                placeholder={copy.handoff.notePlaceholder}
              />
              <div className="flex flex-wrap items-center justify-end gap-2">
                <Button
                  variant="outline"
                  size="pill"
                  disabled={busy || !selected}
                  onClick={() => void submit(false)}
                >
                  {copy.handoff.prepareDraft}
                </Button>
                <Button
                  size="pill"
                  disabled={busy || !selected}
                  onClick={() => void submit(true)}
                >
                  {copy.handoff.runNow}
                </Button>
              </div>
            </>
          )}
        </div>
      </DialogPopup>
    </Dialog>
  );
}

export function CheckpointDialogs() {
  const diffTarget = useRemoteStore((s) => s.checkpointDiffTarget);
  const revertTarget = useRemoteStore((s) => s.checkpointRevertTarget);
  const setDiffTarget = useRemoteStore((s) => s.setCheckpointDiffTarget);
  const setRevertTarget = useRemoteStore((s) => s.setCheckpointRevertTarget);
  const revertCheckpoint = useRemoteStore((s) => s.revertCheckpoint);
  const locale = useRemoteStore((s) => s.locale);
  const copy = getCopy(locale);

  return (
    <>
      <Dialog open={Boolean(diffTarget)} onOpenChange={(o) => !o && setDiffTarget(null)}>
        <DialogPopup size="lg">
          {diffTarget ? (
            <>
              <DialogHeader
                title={`${copy.checkpoints.turn(diffTarget.cp.seq)} · ${copy.checkpoints.viewDiff}`}
                description={diffTarget.cp.prompt || undefined}
              />
              <div className="min-h-0 flex-1 overflow-auto bg-code p-3 font-mono text-xs leading-relaxed">
                {diffTarget.diff ? (
                  diffTarget.diff.split("\n").map((line, idx) => (
                    <div
                      key={idx}
                      className={cn(
                        "px-2 whitespace-pre",
                        line.startsWith("+") && !line.startsWith("+++")
                          ? "bg-diff-addition text-diff-addition-foreground"
                          : line.startsWith("-") && !line.startsWith("---")
                            ? "bg-diff-deletion text-diff-deletion-foreground"
                            : line.startsWith("@@")
                              ? "bg-info/10 text-info-foreground"
                              : "text-foreground/85",
                      )}
                    >
                      {line || " "}
                    </div>
                  ))
                ) : (
                  <p className="py-8 text-center text-muted-foreground">{copy.diff.emptyDiff}</p>
                )}
              </div>
              <div className="flex items-center justify-end gap-2 border-t border-border px-5 py-3">
                <Button
                  size="pill"
                  variant="outline"
                  onClick={() => {
                    const cp = diffTarget.cp;
                    setDiffTarget(null);
                    setRevertTarget(cp);
                  }}
                >
                  <RotateCcwIcon className="size-3.5" />
                  <span>{copy.checkpoints.revert}</span>
                </Button>
              </div>
            </>
          ) : null}
        </DialogPopup>
      </Dialog>

      <Dialog open={Boolean(revertTarget)} onOpenChange={(o) => !o && setRevertTarget(null)}>
        <DialogPopup size="sm">
          {revertTarget ? (
            <>
              <DialogHeader
                title={copy.checkpoints.confirmTitle(revertTarget.seq)}
                description={copy.checkpoints.confirmNote}
              />
              <div className="space-y-2.5 p-5">
                {revertTarget.prompt ? (
                  <p className="rounded-[12px] border border-border bg-muted/60 px-3 py-2 text-xs text-muted-foreground">
                    {revertTarget.prompt}
                  </p>
                ) : null}
                <Button
                  className="w-full"
                  size="pill"
                  onClick={() => void revertCheckpoint(revertTarget, "before", false)}
                >
                  {copy.checkpoints.revertBefore}
                </Button>
                <Button
                  className="w-full"
                  size="pill"
                  variant="secondary"
                  onClick={() => void revertCheckpoint(revertTarget, "before", true)}
                >
                  {copy.checkpoints.revertAndEdit}
                </Button>
                {revertTarget.afterRef ? (
                  <Button
                    className="w-full"
                    size="pill"
                    variant="outline"
                    onClick={() => void revertCheckpoint(revertTarget, "after", false)}
                  >
                    {copy.checkpoints.revertAfter}
                  </Button>
                ) : null}
              </div>
            </>
          ) : null}
        </DialogPopup>
      </Dialog>
    </>
  );
}

export function FilePreviewDialog() {
  const path = useRemoteStore((s) => s.previewFilePath);
  const setPath = useRemoteStore((s) => s.setPreviewFilePath);
  const previewProjectFile = useRemoteStore((s) => s.previewProjectFile);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [content, setContent] = useState<{ kind: "image"; url: string } | { kind: "text"; text: string } | null>(
    null,
  );

  useEffect(() => {
    if (!path) {
      setContent(null);
      setError(null);
      return;
    }
    let revokedUrl: string | null = null;
    const ctrl = new AbortController();
    setLoading(true);
    setError(null);
    setContent(null);

    const load = async () => {
      // Prefer project_preview WebSocket command from e46f4f7; fall back to api/file for older hosts.
      const wsPreview = await previewProjectFile(path);
      if (ctrl.signal.aborted) return;
      if (wsPreview) {
        try {
          const bytes = Uint8Array.from(atob(wsPreview.bodyBase64), (c) => c.charCodeAt(0));
          const mime = wsPreview.contentType.split(";")[0];
          if (mime.startsWith("image/")) {
            const blob = new Blob([bytes], { type: mime });
            revokedUrl = URL.createObjectURL(blob);
            setContent({ kind: "image", url: revokedUrl });
          } else {
            setContent({ kind: "text", text: new TextDecoder().decode(bytes) });
          }
          setLoading(false);
          return;
        } catch {
          // Fall through to HTTP fetch.
        }
      }

      const url = resolveUrl(
        `api/file?path=${encodeURIComponent(path)}`,
        window.location,
        activeConnectionTarget(),
      );
      const token = activeDeviceToken();
      const resp = await fetch(url, {
        signal: ctrl.signal,
        headers: token ? { authorization: `Bearer ${token}` } : undefined,
      });
      if (!resp.ok) throw new Error(`HTTP ${resp.status}`);
      const ct = resp.headers.get("content-type") || "";
      if (ct.startsWith("image/")) {
        const blob = await resp.blob();
        revokedUrl = URL.createObjectURL(blob);
        setContent({ kind: "image", url: revokedUrl });
      } else {
        const text = await resp.text();
        setContent({ kind: "text", text });
      }
    };

    load()
      .catch((err: unknown) => {
        if (ctrl.signal.aborted) return;
        setError(err instanceof Error ? err.message : "Failed to load file");
      })
      .finally(() => {
        if (!ctrl.signal.aborted) setLoading(false);
      });

    return () => {
      ctrl.abort();
      if (revokedUrl) URL.revokeObjectURL(revokedUrl);
    };
  }, [path, previewProjectFile]);

  return (
    <Dialog open={Boolean(path)} onOpenChange={(o) => !o && setPath(null)}>
      <DialogPopup size="xl">
        <DialogHeader title={path?.split(/[\\/]/).at(-1) || "File"} description={path || undefined} />
        <div className="min-h-[240px] flex-1 overflow-auto bg-code p-4">
          {loading ? (
            <div className="flex h-52 items-center justify-center">
              <Spinner />
            </div>
          ) : error ? (
            <p className="py-12 text-center text-xs text-error-foreground">{error}</p>
          ) : content?.kind === "image" ? (
            <div className="flex justify-center">
              <img
                src={content.url}
                alt={path || "Preview"}
                className="max-h-[65dvh] rounded-xl border border-border object-contain"
              />
            </div>
          ) : content?.kind === "text" ? (
            <pre className="font-mono text-xs leading-relaxed text-foreground/90 whitespace-pre-wrap break-words select-text">
              {content.text}
            </pre>
          ) : null}
        </div>
      </DialogPopup>
    </Dialog>
  );
}

export function SettingsDialog() {
  const open = useRemoteStore((s) => s.settingsOpen);
  const setOpen = useRemoteStore((s) => s.setSettingsOpen);
  const theme = useRemoteStore((s) => s.theme);
  const locale = useRemoteStore((s) => s.locale);
  const online = useRemoteStore((s) => s.online);
  const computerName = useRemoteStore((s) => s.computerName);

  const setTheme = useRemoteStore((s) => s.setTheme);
  const setLocale = useRemoteStore((s) => s.setLocale);
  const reconnect = useRemoteStore((s) => s.reconnect);
  const unpair = useRemoteStore((s) => s.unpair);

  const copy = getCopy(locale);

  const themeOptions: { id: ThemePreference; label: string; icon: React.ReactNode }[] = [
    { id: "auto", label: copy.settingsDialog.themeAuto, icon: <SunMoonIcon className="size-3.5" /> },
    { id: "light", label: copy.settingsDialog.themeLight, icon: <SunIcon className="size-3.5" /> },
    { id: "dark", label: copy.settingsDialog.themeDark, icon: <MoonIcon className="size-3.5" /> },
  ];

  const langOptions: { id: Locale; label: string }[] = [
    { id: "zh", label: "简体中文" },
    { id: "en", label: "English" },
  ];

  return (
    <Dialog open={open} onOpenChange={setOpen}>
      <DialogPopup size="sm">
        <DialogHeader title={copy.settingsDialog.title} />
        <div className="space-y-5 p-5">
          {/* Theme */}
          <div className="space-y-2">
            <label className="text-xs font-medium text-muted-foreground">
              {copy.settingsDialog.appearance}
            </label>
            <div className="grid grid-cols-3 gap-1.5 rounded-full bg-secondary p-1">
              {themeOptions.map((opt) => (
                <button
                  key={opt.id}
                  type="button"
                  onClick={(e) => {
                    const rect = e.currentTarget.getBoundingClientRect();
                    setTheme(opt.id, {
                      x: rect.left + rect.width / 2,
                      y: rect.top + rect.height / 2,
                    });
                  }}
                  className={cn(
                    "inline-flex cursor-pointer items-center justify-center gap-1.5 rounded-full py-1.5 text-xs font-medium transition-all",
                    theme === opt.id
                      ? "bg-card text-foreground shadow-xs dark:bg-white/14 dark:shadow-none"
                      : "text-muted-foreground hover:text-foreground",
                  )}
                >
                  {opt.icon}
                  <span>{opt.label}</span>
                </button>
              ))}
            </div>
          </div>

          {/* Language */}
          <div className="space-y-2">
            <label className="flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
              <GlobeIcon className="size-3.5" />
              <span>{copy.settingsDialog.language}</span>
            </label>
            <div className="grid grid-cols-2 gap-1.5 rounded-full bg-secondary p-1">
              {langOptions.map((opt) => (
                <button
                  key={opt.id}
                  type="button"
                  onClick={() => setLocale(opt.id)}
                  className={cn(
                    "cursor-pointer rounded-full py-1.5 text-xs font-medium transition-all",
                    locale === opt.id
                      ? "bg-card text-foreground shadow-xs dark:bg-white/14 dark:shadow-none"
                      : "text-muted-foreground hover:text-foreground",
                  )}
                >
                  {opt.label}
                </button>
              ))}
            </div>
          </div>

          {/* Connection Status & Actions */}
          <div className="space-y-2.5 rounded-[16px] border border-border bg-muted/45 p-3.5">
            <div className="flex items-center justify-between text-xs">
              <span className="text-muted-foreground">{copy.settingsDialog.computer}</span>
              <span className="font-medium text-foreground">{computerName || "—"}</span>
            </div>
            <div className="flex items-center justify-between text-xs">
              <span className="text-muted-foreground">{copy.settingsDialog.connection}</span>
              <span className="inline-flex items-center gap-1.5 font-medium">
                <span
                  className={cn("size-2 rounded-full", online ? "bg-success" : "bg-error")}
                />
                <span>{online ? copy.status.online : copy.status.offline}</span>
              </span>
            </div>
            <div className="flex items-center gap-2 pt-1.5">
              <Button
                size="sm-pill"
                variant="outline"
                className="flex-1"
                onClick={() => {
                  reconnect();
                  setOpen(false);
                }}
              >
                <RefreshCwIcon className="size-3.5" />
                <span>{copy.settingsDialog.reconnect}</span>
              </Button>
              {!isDesktopEmbed() ? (
                <Button
                  size="sm-pill"
                  variant="ghost-destructive"
                  onClick={() => unpair()}
                >
                  <UnlinkIcon className="size-3.5" />
                  <span>{copy.settingsDialog.unpair}</span>
                </Button>
              ) : null}
            </div>
          </div>
        </div>
      </DialogPopup>
    </Dialog>
  );
}
