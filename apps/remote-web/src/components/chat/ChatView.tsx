//! T3 Code main chat canvas assembling MessagesTimeline (or DraftHero) with the floating Composer.
import { Composer } from "~/components/chat/Composer";
import { MessagesTimeline } from "~/components/chat/MessagesTimeline";
import { DraftHero, NoProjectsHero } from "~/components/chat/NoProjectsHero";
import { placeKey, useRemoteStore } from "~/transport/store";

export function ChatView() {
  const place = useRemoteStore((s) => s.place);
  const rows = useRemoteStore((s) => s.rows);

  if (!place) {
    return (
      <main className="flex min-h-0 min-w-0 flex-1 flex-col bg-background">
        <NoProjectsHero />
      </main>
    );
  }

  const showDraftHero = place.kind === "draft" && rows.length === 0;

  return (
    <main className="relative flex min-h-0 min-w-0 flex-1 flex-col bg-background">
      {showDraftHero ? <DraftHero /> : <MessagesTimeline />}
      <Composer key={placeKey(place)} />
    </main>
  );
}
