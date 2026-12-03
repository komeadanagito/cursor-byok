//! OAuth-only Antigravity configuration page: Google Official account status + local config.json editor.
import { useCallback, useEffect, useState } from "react";
import { api, type AntigravitySnapshot } from "../../shared/api";
import antigravityIconUrl from "../../shared/assets/icons/antigravity.svg";
import { PageActions } from "../../shell/PageActions";
import { PageContent } from "../../shell/layout/PageContent";
import { Button } from "../../shared/ui/Button";
import { Card } from "../../shared/ui/Card";
import { FormField, TextInput } from "../../shared/ui/FormControls";
import { Icon } from "../../shared/ui/Icon";
import { JsonEditor } from "../../shared/ui/JsonEditor";
import { useMessage } from "../../shared/ui/message";
import styles from "./AgentProviderPage.module.scss";

export function AntigravityPage() {
  const message = useMessage();
  const [snapshot, setSnapshot] = useState<AntigravitySnapshot | null>(null);
  const [defaultModel, setDefaultModel] = useState("");
  const [configJson, setConfigJson] = useState("{}");
  const [busy, setBusy] = useState(false);

  const report = useCallback(
    (cause: unknown) => message(cause instanceof Error ? cause.message : String(cause)),
    [message],
  );

  const load = useCallback(async () => {
    try {
      const next = await api.antigravityConfig();
      setSnapshot(next);
      setDefaultModel(next.default_model);
      setConfigJson(next.config_json);
    } catch (cause) {
      report(cause);
    }
  }, [report]);

  useEffect(() => {
    void load();
  }, [load]);

  const save = async () => {
    setBusy(true);
    try {
      const next = await api.saveAntigravityConfig({
        config_json: configJson,
        default_model: defaultModel.trim(),
      });
      setSnapshot(next);
      setDefaultModel(next.default_model);
      setConfigJson(next.config_json);
      message(t("Antigravity 配置已保存"));
    } catch (cause) {
      report(cause);
    } finally {
      setBusy(false);
    }
  };

  const dirty =
    snapshot !== null &&
    (defaultModel.trim() !== snapshot.default_model.trim() || configJson !== snapshot.config_json);

  const content = (
    <div className={styles.page}>
      <PageActions>
        <Button size="small" variant="primary" disabled={busy || !dirty} onClick={() => void save()}>
          {t("保存配置")}
        </Button>
      </PageActions>

      <Card className={styles.providerCard}>
        <div className={styles.providerRow}>
          <div className={styles.providerMain}>
            <Icon src={antigravityIconUrl} size="1.35em" />
            <div className={styles.providerCopy}>
              <div className={styles.providerTitleRow}>
                <strong>Google Official</strong>
                <span className={styles.officialTag}>{t("官方")}</span>
                <span className={styles.officialTag}>OAuth</span>
              </div>
              <small>
                {t("Antigravity 使用 Google OAuth 个人账号登录，无需配置第三方 API Key 供应商")}
              </small>
            </div>
          </div>
          <div className={styles.providerActions}>
            <span className={styles.inUseTag}>
              <span className={styles.dot} aria-hidden="true" />
              {snapshot?.installed ? t("已检测到") : t("官方登录")}
            </span>
          </div>
        </div>
      </Card>

      <Card className={styles.configCard}>
        <div className={styles.configHeader}>
          <div className={styles.configTitle}>
            <strong>{t("Antigravity 本地配置")}</strong>
            {snapshot?.config_path && <code className={styles.pathCode}>{snapshot.config_path}</code>}
          </div>
        </div>

        <FormField
          label={t("默认模型")}
          hint="userSettings.models.default"
        >
          <TextInput
            value={defaultModel}
            placeholder="gemini-3-pro"
            spellCheck={false}
            onChange={(e) => setDefaultModel(e.target.value)}
          />
        </FormField>

        <FormField
          label="config.json"
          hint={t("保存时自动保留 userSettings / plugins / sidecars，不写入第三方 API 网关")}
        >
          <JsonEditor
            value={configJson}
            height={320}
            ariaLabel="Antigravity config.json"
            onChange={setConfigJson}
          />
        </FormField>
      </Card>
    </div>
  );

  return <PageContent title="Antigravity" sections={[{ key: "agent-antigravity", estimatedHeight: 680, content }]} />;
}
