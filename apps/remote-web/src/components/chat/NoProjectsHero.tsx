//! T3 Code NoProjectsHero and DraftHeroHeadline views styled with QueryOne typography and a segmented agent picker.
import { FolderIcon, MessageSquareDashedIcon, PlusIcon, SearchIcon } from "lucide-react";

import { AgentIcon } from "~/components/brand/AgentIcon";
import { Button } from "~/components/ui/button";
import { Empty, EmptyDescription, EmptyTitle } from "~/components/ui/primitives";
import { getCopy } from "~/lib/i18n";
import { projectAgents } from "~/lib/protocol";
import { cn, workspaceTitle } from "~/lib/utils";
import { pickDesktopProjectFolder } from "~/transport/link";
import { useRemoteStore } from "~/transport/store";

export function NoProjectsHero() {
  const overview = useRemoteStore((s) => s.overview);
  const locale = useRemoteStore((s) => s.locale);
  const setAddProjectOpen = useRemoteStore((s) => s.setAddProjectOpen);
  const addProject = useRemoteStore((s) => s.addProject);
  const startScratch = useRemoteStore((s) => s.startScratch);
  const setCommandPaletteOpen = useRemoteStore((s) => s.setCommandPaletteOpen);

  const copy = getCopy(locale);
  const hasProjects = (overview?.workspaces.length ?? 0) > 0;

  return (
    <Empty size="hero" className="q-fade-up flex-1">
      <div className="w-full max-w-lg px-4 py-10">
        <EmptyTitle>{hasProjects ? copy.selectThreadTitle : copy.heroTitle}</EmptyTitle>
        <EmptyDescription>
          {hasProjects ? copy.selectThreadDesc : copy.heroDesc}
        </EmptyDescription>

        <div className="mt-6 inline-flex max-w-full flex-wrap items-center justify-center gap-1 rounded-xl border border-border/70 bg-secondary/75 p-1.5">
          {hasProjects ? (
            <Button size="pill" onClick={() => setCommandPaletteOpen(true)}>
              <SearchIcon className="size-3.5" />
              <span>{copy.searchShort}</span>
            </Button>
          ) : (
            <Button
              size="pill"
              onClick={() => {
                if (!pickDesktopProjectFolder((path) => void addProject(path))) {
                  setAddProjectOpen(true);
                }
              }}
            >
              <PlusIcon className="size-3.5" />
              <span>{copy.addProject}</span>
            </Button>
          )}
          <Button size="pill" variant="outline" onClick={() => void startScratch()}>
            <MessageSquareDashedIcon className="size-3.5" />
            <span>{copy.startWithoutProject}</span>
          </Button>
        </div>
      </div>
    </Empty>
  );
}

export function DraftHero() {
  const overview = useRemoteStore((s) => s.overview);
  const place = useRemoteStore((s) => s.place);
  const locale = useRemoteStore((s) => s.locale);
  const updateDraftOptions = useRemoteStore((s) => s.updateDraftOptions);

  const copy = getCopy(locale);
  if (!place || place.kind !== "draft") return null;

  const workspace = overview?.workspaces.find((w) => w.id === place.workspace) ?? null;
  const agents = projectAgents(overview, place.workspace);

  return (
    <div className="q-fade-up flex flex-1 flex-col items-center justify-center px-6 text-center">
      <div className="mb-3 inline-flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
        <FolderIcon className="size-3.5" />
        <span>{workspace ? workspaceTitle(workspace) : place.workspace}</span>
      </div>

      <h1 className="text-2xl font-semibold tracking-[-0.03em] text-foreground sm:text-3xl">
        {copy.heroTitle}
      </h1>
      <p className="mt-2 text-sm text-muted-foreground">{copy.draftSubtitle}</p>

      {agents.length > 0 ? (
        <div className="mt-6 inline-flex max-w-full flex-wrap items-center justify-center gap-1 rounded-xl border border-border/70 bg-secondary/75 p-1">
          {agents.map((agentId) => {
            const active = place.agent === agentId;
            return (
              <button
                key={agentId}
                type="button"
                aria-label={copy.agents[agentId] ?? agentId}
                aria-pressed={active}
                onClick={() => updateDraftOptions({ agent: agentId })}
                className={cn(
                  "inline-flex h-9 cursor-pointer items-center gap-2 rounded-lg px-3.5 text-[13px] font-medium transition-colors focus-visible:outline-2 focus-visible:outline-ring",
                  active
                    ? "bg-card text-foreground shadow-sm ring-1 ring-border/60"
                    : "text-muted-foreground hover:bg-card/60 hover:text-foreground",
                )}
              >
                <AgentIcon agent={agentId} className="size-4" />
                <span>{copy.agents[agentId] ?? agentId}</span>
              </button>
            );
          })}
        </div>
      ) : null}
    </div>
  );
}
