import { useCallback, useEffect, useState } from "react";
import { useKeepAliveContext } from "keepalive-for-react";
import { api, type LlmCall } from "../../shared/api";
import { CallList } from "./CallList";
import { agentLabel, callAgentKey } from "./tokenParts";
import { PageActions } from "../../shell/PageActions";
import { Button } from "../../shared/ui/Button";
import { Checkbox } from "../../shared/ui/Checkbox";
import { TextInput } from "../../shared/ui/FormControls";
import { Select } from "../../shared/ui/Select";
import { PageContent } from "../../shell/layout/PageContent";
import { appStore, useAppStore } from "../../shared/store/appStore";

const CALL_REFRESH_INTERVAL_MS = 2_000;
const PAGE_SIZE = 100;

export function CallsPage() {
  const { active } = useKeepAliveContext();
  const { calls: storeCalls, theme } = useAppStore();
  const dark = theme === "default-dark";
  const [model, setModel] = useState("");
  const [conversation, setConversation] = useState("");
  const [agent, setAgent] = useState("");
  const [failures, setFailures] = useState(false);
  const [queryText, setQueryText] = useState("");
  const [extraCalls, setExtraCalls] = useState<LlmCall[]>([]);
  const [loadingMore, setLoadingMore] = useState(false);
  const [hasMore, setHasMore] = useState(true);

  useEffect(() => {
    if (!active) return;
    let disposed = false;
    let timer: number | null = null;
    const poll = async () => {
      if (document.visibilityState === "visible") await appStore.refreshCalls();
      if (!disposed) timer = window.setTimeout(() => void poll(), CALL_REFRESH_INTERVAL_MS);
    };
    const onVisibility = () => {
      if (document.visibilityState === "visible") void appStore.refreshCalls();
    };
    void appStore.refreshCalls();
    timer = window.setTimeout(() => void poll(), CALL_REFRESH_INTERVAL_MS);
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      disposed = true;
      if (timer !== null) window.clearTimeout(timer);
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [active]);

  const mergedCalls = (() => {
    const byId = new Map<string, LlmCall>();
    for (const c of storeCalls) byId.set(c.call_id, c);
    for (const c of extraCalls) {
      if (!byId.has(c.call_id)) byId.set(c.call_id, c);
    }
    return [...byId.values()].sort((a, b) => b.created_at_ms - a.created_at_ms);
  })();

  const loadMore = useCallback(async () => {
    setLoadingMore(true);
    try {
      const page = await api.calls({
        limit: PAGE_SIZE,
        offset: mergedCalls.length,
        status: failures ? "failed" : "all",
        model: model || undefined,
        q: queryText.trim() || undefined,
      });
      if (page.length < PAGE_SIZE) setHasMore(false);
      if (page.length > 0) {
        setExtraCalls((prev) => [...prev, ...page]);
      }
    } finally {
      setLoadingMore(false);
    }
  }, [failures, mergedCalls.length, model, queryText]);

  const models = [...new Map(mergedCalls.map((call) => [call.model_id, call.display_name])).entries()];
  const conversations = [...new Set(mergedCalls.map((call) => call.conversation_id).filter(Boolean))];
  const agents = [...new Map(mergedCalls.map((call) => [callAgentKey(call), agentLabel(call)])).entries()];
  const q = queryText.trim().toLowerCase();
  const filtered = mergedCalls.filter((call) => (!model || call.model_id === model)
    && (!agent || callAgentKey(call) === agent)
    && (!conversation || call.conversation_id === conversation)
    && (!failures || ["failed", "error"].includes(call.status))
    && (!q || call.model_id.toLowerCase().includes(q)
      || call.display_name.toLowerCase().includes(q)
      || call.conversation_id.toLowerCase().includes(q)
      || (call.error_message ?? "").toLowerCase().includes(q)));

  return <>
    <PageActions>
      <TextInput
        value={queryText}
        placeholder={t("搜索模型 / 会话 / 错误")}
        onChange={(e) => setQueryText(e.target.value)}
        style={{ width: 170 }}
      />
      <Select value={model} ariaLabel={t("筛选模型")} onChange={setModel} options={[{ value: "", label: t("全部模型") }, ...models.map(([value, label]) => ({ value, label }))]} />
      <Select value={conversation} ariaLabel={t("筛选会话")} onChange={setConversation} options={[{ value: "", label: t("全部会话") }, ...conversations.map((value) => ({ value, label: value.slice(0, 12) }))]} />
      <Select value={agent} ariaLabel={t("筛选代理")} onChange={setAgent} options={[{ value: "", label: t("全部代理") }, ...agents.map(([value, label]) => ({ value, label }))]} />
      <Checkbox checked={failures} onChange={setFailures} label={t("仅失败")} />
    </PageActions>
    <PageContent title={t("调用")} sections={[
      {
        key: "calls",
        estimatedHeight: 1_200,
        content: <>
          <CallList calls={filtered} dark={dark} onOpenExternal={(call) => void appStore.openCallDetails(call.call_id)} />
          {hasMore && mergedCalls.length >= PAGE_SIZE && (
            <div style={{ display: "flex", justifyContent: "center", padding: "12px 0 4px" }}>
              <Button size="small" disabled={loadingMore} onClick={() => void loadMore()}>
                {loadingMore ? t("加载中…") : t("加载更多")}
              </Button>
            </div>
          )}
        </>,
      },
    ]} />
  </>;
}
