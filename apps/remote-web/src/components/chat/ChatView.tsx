//! T3 Code main chat canvas assembling MessagesTimeline (or DraftHero) with the floating Composer.
import { Composer } from "~/components/chat/Composer";
import { MessagesTimeline } from "~/components/chat/MessagesTimeline";
import { DraftHero, NoProjectsHero } from "~/components/chat/NoProjectsHero";
import { placeKey, useRemoteStore } from "~/transport/store";

export function ChatView() {
  const place = useRemoteStore((s) => s.place);
  const zh=useRemoteStore(s=>s.locale==="zh");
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
      {showDraftHero && place.kind==="draft" && place.conversation ? <div className="min-h-0 flex-1 overflow-auto px-6 py-5">
        <h2 className="mb-1 font-medium">{zh?"对话分支":"Conversation branch"} · {place.conversation.title}</h2>
        <p className="mb-4 text-xs text-muted-foreground">{zh?"首条消息将附带以下最近问答。原聊天和 Git 分支保持不变。":"Your first message includes this recent conversation. The original chat and Git branch stay unchanged."}</p>
        <div className="text-sm leading-relaxed whitespace-pre-wrap break-words select-text">{place.conversation.text}</div>
      </div>:showDraftHero ? <DraftHero /> : <MessagesTimeline />}
      <Composer key={placeKey(place)} />
    </main>
  );
}
