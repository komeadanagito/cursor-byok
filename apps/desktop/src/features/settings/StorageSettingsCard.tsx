import { useEffect, useState } from "react";
import {
  api,
  type RetentionPolicy,
  type RetentionSettings,
  type StatisticsStorage,
  type StatisticsStorageScope,
} from "../../shared/api";
import { appStore, useAppStore } from "../../shared/store/appStore";
import { Button } from "../../shared/ui/Button";
import { ConfirmDialog } from "../../shared/ui/ConfirmDialog";
import { TextInput } from "../../shared/ui/FormControls";
import { Icon } from "../../shared/ui/Icon";
import { folderOpenIcon } from "../../shared/ui/icons";
import { useMessage } from "../../shared/ui/message";
import { Select } from "../../shared/ui/Select";
import { TitledCard } from "../../shared/ui/TitledCard";
import { TooltipTrigger } from "../../shared/ui/TooltipTrigger";
import styles from "./StorageSettingsCard.module.scss";

const DETAIL_ADVISORY_THRESHOLD_BYTES = 256 * 1024 * 1024;
const VISIBLE_FREE_THRESHOLD_BYTES = 1024 * 1024;

export function formatStorageBytes(bytes: number): string {
  const safe = Math.max(0, bytes);
  if (safe < 1024) return `${safe} B`;
  const kb = safe / 1024;
  if (kb < 1024) return `${kb >= 100 ? kb.toFixed(0) : kb.toFixed(1)} KB`;
  const mb = kb / 1024;
  if (mb < 1024) return `${mb >= 100 ? mb.toFixed(1) : mb.toFixed(2)} MB`;
  const gb = mb / 1024;
  return `${gb.toFixed(2)} GB`;
}

export function StorageSettingsCard() {
  const { detailed } = useAppStore();
  const message = useMessage();
  const [storage, setStorage] = useState<StatisticsStorage | null>(null);
  const [retention, setRetention] = useState<RetentionSettings>({ policy: "90_days", custom_days: 90 });
  const [customDays, setCustomDays] = useState("90");
  const [savingRetention, setSavingRetention] = useState(false);
  const [compacting, setCompacting] = useState(false);
  const [openingDir, setOpeningDir] = useState(false);
  const [confirmClear, setConfirmClear] = useState(false);
  const [clearScope, setClearScope] = useState<StatisticsStorageScope>("details");
  const [clearing, setClearing] = useState(false);

  useEffect(() => {
    const report = (cause: unknown) => message(cause instanceof Error ? cause.message : String(cause));
    void api.statisticsStorage().then(setStorage).catch(report);
    void api.retentionSettings().then((next) => {
      setRetention(next);
      setCustomDays(String(next.custom_days));
    }).catch(report);
  }, [message]);

  const openDirectory = async () => {
    try {
      setOpeningDir(true);
      await api.openDataDirectory();
    } catch (cause) {
      message(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setOpeningDir(false);
    }
  };

  const compactStorage = async () => {
    try {
      setCompacting(true);
      const result = await api.compactStorage();
      setStorage(await api.statisticsStorage());
      message(
        result.reclaimed_bytes > 0
          ? t("数据库压缩完成，释放 {size}", { size: formatStorageBytes(result.reclaimed_bytes) })
          : t("数据库已处于紧凑状态，无需额外释放空间"),
      );
    } catch (cause) {
      message(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setCompacting(false);
    }
  };

  const clearStorage = async () => {
    try {
      setClearing(true);
      const result = await api.clearStatisticsStorage(clearScope);
      setStorage(result.storage);
      setConfirmClear(false);
      if (clearScope === "all") {
        await appStore.refresh();
      }
      const size = formatStorageBytes(result.reclaimed_bytes);
      if (clearScope === "cache") {
        message(t("本地缓存已清理，释放 {size}", { size }));
      } else if (clearScope === "all") {
        message(t("全部统计与缓存已清理，释放 {size}", { size }));
      } else {
        message(t("详细记录已清理，释放 {size}", { size }));
      }
    } catch (cause) {
      message(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setClearing(false);
    }
  };

  const saveRetention = async (next: RetentionSettings) => {
    try {
      setSavingRetention(true);
      const saved = await api.setRetentionSettings(next);
      setRetention(saved);
      setCustomDays(String(saved.custom_days));
      setStorage(await api.statisticsStorage());
      message(t("数据保留策略已保存"));
    } catch (cause) {
      message(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setSavingRetention(false);
    }
  };

  const cacheAndLogBytes = storage ? storage.cache_bytes + storage.log_bytes : 0;
  const summaryAndFreeBytes = storage ? storage.summary_bytes + storage.free_bytes : 0;
  const totalBytes = storage
    ? storage.database_bytes + storage.cache_bytes + storage.log_bytes + storage.plugin_bytes
    : 0;
  const detailBloated = Boolean(storage && storage.detail_bytes >= DETAIL_ADVISORY_THRESHOLD_BYTES);

  const segments = storage
    ? [
        { key: "details", bytes: storage.detail_bytes, className: styles.segDetails },
        { key: "conversations", bytes: storage.conversation_bytes, className: styles.segConversations },
        { key: "database", bytes: summaryAndFreeBytes, className: styles.segDatabase },
        { key: "plugins", bytes: storage.plugin_bytes, className: styles.segPlugins },
        { key: "cache", bytes: cacheAndLogBytes, className: styles.segCache },
      ].filter((segment) => segment.bytes > 0)
    : [];

  const detailReclaimEstimate = storage ? storage.detail_bytes + storage.free_bytes : 0;
  const cacheReclaimEstimate = storage ? storage.cache_bytes : 0;
  const allReclaimEstimate = detailReclaimEstimate + cacheReclaimEstimate;

  const scopeOptions: Array<{
    scope: StatisticsStorageScope;
    title: string;
    description: string;
    estimate: number;
  }> = [
    {
      scope: "details",
      title: t("仅清理详细记录"),
      description: t("删除完整请求报文、流响应分片和追踪附件，保留所有对话上下文、调用汇总与配置。"),
      estimate: detailReclaimEstimate,
    },
    {
      scope: "cache",
      title: t("仅清理本地缓存"),
      description: t("清空网页抓取与语义检索缓存文件，保留全部数据库统计记录、对话与配置。"),
      estimate: cacheReclaimEstimate,
    },
    {
      scope: "all",
      title: t("清理全部统计与缓存"),
      description: t("删除所有调用汇总、详细报文、追踪记录与本地缓存。对话上下文、模型配置、插件凭证与 CA 不会受影响。"),
      estimate: allReclaimEstimate,
    },
  ];

  const headerAction = storage?.data_dir ? (
    <TooltipTrigger label={storage.data_dir}>
      <Button size="small" disabled={openingDir} onClick={() => void openDirectory()}>
        <Icon icon={folderOpenIcon} size="1.05em" />
        <span>{t("打开目录")}</span>
      </Button>
    </TooltipTrigger>
  ) : undefined;

  return (
    <div className={styles.root}>
      <TitledCard title={t("存储管理")} action={headerAction}>
        <div className={styles.overview}>
          <div className={styles.heroRow}>
            <div className={styles.heroMetric}>
              <div className={styles.eyebrowRow}>
                <span className={styles.eyebrow}>{t("本地数据总占用")}</span>
                {storage && storage.free_bytes >= VISIBLE_FREE_THRESHOLD_BYTES && (
                  <span className={styles.freeBadge}>
                    {t("空闲页 {size}", { size: formatStorageBytes(storage.free_bytes) })}
                  </span>
                )}
              </div>
              <div className={styles.heroValueRow}>
                <strong className={styles.heroValue}>
                  {storage ? formatStorageBytes(totalBytes) : t("计算中…")}
                </strong>
                {storage && (
                  <span className={styles.heroMeta}>
                    {t("调用 {calls} 条 · 对话 {conversations} 个", {
                      calls: storage.call_count,
                      conversations: storage.conversation_count,
                    })}
                  </span>
                )}
              </div>
            </div>
            <div className={styles.heroActions}>
              <Button
                size="small"
                disabled={!storage || compacting || clearing}
                onClick={() => void compactStorage()}
              >
                {compacting ? t("压缩中…") : t("压缩数据库")}
              </Button>
              <Button
                size="small"
                variant={detailBloated ? "primary" : "secondary"}
                disabled={!storage || clearing || compacting}
                onClick={() => {
                  setClearScope("details");
                  setConfirmClear(true);
                }}
              >
                {t("清理空间")}
              </Button>
            </div>
          </div>

          <div className={styles.meterTrack} aria-hidden="true">
            {segments.map((segment) => (
              <div
                key={segment.key}
                className={`${styles.meterSegment} ${segment.className}`}
                style={{ flexGrow: segment.bytes }}
              />
            ))}
          </div>

          {storage && (
            <div className={styles.breakdownGrid}>
              <div className={styles.tile}>
                <div className={styles.tileHeader}>
                  <span className={styles.tileTitle}>
                    <span className={`${styles.dot} ${styles.segDetails}`} />
                    <span>{t("详细报文与追踪")}</span>
                  </span>
                  <span className={styles.tileBytes}>{formatStorageBytes(storage.detail_bytes)}</span>
                </div>
                <span className={styles.tileMeta}>
                  {t("{detailed} 条完整报文 · {traces} 条追踪", {
                    detailed: storage.detailed_call_count,
                    traces: storage.trace_count,
                  })}
                </span>
              </div>

              <div className={styles.tile}>
                <div className={styles.tileHeader}>
                  <span className={styles.tileTitle}>
                    <span className={`${styles.dot} ${styles.segConversations}`} />
                    <span>{t("对话与上下文")}</span>
                  </span>
                  <span className={styles.tileBytes}>{formatStorageBytes(storage.conversation_bytes)}</span>
                </div>
                <span className={styles.tileMeta}>
                  {t("{conversations} 个会话（清理统计时保留）", {
                    conversations: storage.conversation_count,
                  })}
                </span>
              </div>

              <div className={styles.tile}>
                <div className={styles.tileHeader}>
                  <span className={styles.tileTitle}>
                    <span className={`${styles.dot} ${styles.segDatabase}`} />
                    <span>{t("调用统计与索引")}</span>
                  </span>
                  <span className={styles.tileBytes}>{formatStorageBytes(summaryAndFreeBytes)}</span>
                </div>
                <span className={styles.tileMeta}>
                  {storage.free_bytes >= VISIBLE_FREE_THRESHOLD_BYTES
                    ? t("{calls} 条调用汇总 · 可压缩 {free}", {
                        calls: storage.call_count,
                        free: formatStorageBytes(storage.free_bytes),
                      })
                    : t("{calls} 条调用汇总与数据库索引", { calls: storage.call_count })}
                </span>
              </div>

              <div className={styles.tile}>
                <div className={styles.tileHeader}>
                  <span className={styles.tileTitle}>
                    <span className={`${styles.dot} ${styles.segPlugins}`} />
                    <span>{t("插件与运行时")}</span>
                  </span>
                  <span className={styles.tileBytes}>{formatStorageBytes(storage.plugin_bytes)}</span>
                </div>
                <span className={styles.tileMeta}>{t("Deno 运行时与订阅凭证")}</span>
              </div>

              <div className={styles.tile}>
                <div className={styles.tileHeader}>
                  <span className={styles.tileTitle}>
                    <span className={`${styles.dot} ${styles.segCache}`} />
                    <span>{t("缓存与日志")}</span>
                  </span>
                  <span className={styles.tileBytes}>{formatStorageBytes(cacheAndLogBytes)}</span>
                </div>
                <span className={styles.tileMeta}>
                  {t("缓存 {cache} · 日志 {logs}", {
                    cache: formatStorageBytes(storage.cache_bytes),
                    logs: formatStorageBytes(storage.log_bytes),
                  })}
                </span>
              </div>
            </div>
          )}

          {storage && detailBloated && (
            <div className={styles.advisory}>
              <span>
                {detailed
                  ? t("详细模式已开启，请求报文与追踪附件已占用 {size}；清理后不影响对话上下文与用量汇总。", {
                      size: formatStorageBytes(storage.detail_bytes),
                    })
                  : t("历史详细报文与追踪附件占用 {size}；清理后不影响对话上下文与用量汇总。", {
                      size: formatStorageBytes(storage.detail_bytes),
                    })}
              </span>
              <Button
                size="small"
                disabled={clearing || compacting}
                onClick={() => {
                  setClearScope("details");
                  setConfirmClear(true);
                }}
              >
                {t("释放详细记录")}
              </Button>
            </div>
          )}
        </div>

        <div className={styles.retentionRow}>
          <div className={styles.retentionCopy}>
            <strong>{t("数据保留")}</strong>
            <small>{t("自动清理超过保留期的调用记录，对话与模型配置不受影响。")}</small>
          </div>
          <div className={styles.retentionControls}>
            <div className={styles.retentionSelect}>
              <Select
                value={retention.policy}
                ariaLabel={t("数据保留")}
                options={[
                  { value: "90_days", label: t("保留 90 天") },
                  { value: "180_days", label: t("保留 180 天") },
                  { value: "custom", label: t("自定义天数") },
                  { value: "unlimited", label: t("无限制") },
                ]}
                onChange={(value) => {
                  const policy = value as RetentionPolicy;
                  if (policy === "custom") {
                    setRetention({ ...retention, policy });
                  } else {
                    void saveRetention({ ...retention, policy });
                  }
                }}
              />
            </div>
            {retention.policy === "custom" && (
              <div className={styles.customDaysRow}>
                <TextInput
                  type="number"
                  min={1}
                  max={3650}
                  value={customDays}
                  onChange={(event) => setCustomDays(event.target.value)}
                />
                <Button
                  size="small"
                  disabled={savingRetention}
                  onClick={() => {
                    const days = Number.parseInt(customDays, 10);
                    if (!Number.isInteger(days) || days < 1 || days > 3650) {
                      message(t("自定义保留天数需在 1–3650 之间"));
                      return;
                    }
                    void saveRetention({ policy: "custom", custom_days: days });
                  }}
                >
                  {t("应用")}
                </Button>
              </div>
            )}
          </div>
        </div>
      </TitledCard>

      <ConfirmDialog
        open={confirmClear}
        title={t("选择要清理的存储内容")}
        busy={clearing}
        cancelLabel={t("取消")}
        confirmLabel={clearing ? t("清理中…") : t("确认清理")}
        onCancel={() => setConfirmClear(false)}
        onConfirm={() => void clearStorage()}
      >
        <div className={styles.scopeList} role="radiogroup" aria-label={t("清理范围")}>
          {scopeOptions.map((option) => (
            <button
              key={option.scope}
              type="button"
              role="radio"
              aria-checked={clearScope === option.scope}
              className={styles.scopeOption}
              onClick={() => setClearScope(option.scope)}
            >
              <div className={styles.scopeHeader}>
                <strong>{option.title}</strong>
                <span className={styles.scopeEstimate}>
                  {t("预计释放 {size}", { size: formatStorageBytes(option.estimate) })}
                </span>
              </div>
              <small>{option.description}</small>
            </button>
          ))}
        </div>
      </ConfirmDialog>
    </div>
  );
}
