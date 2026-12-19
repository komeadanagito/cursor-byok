//! Persists the synced Antigravity ACP catalog separately from manually editable models.
use super::{now_ms, Store};
use crate::{provider::acp::Catalog, Result};

impl Store {
    pub(crate) async fn acp_catalog(&self) -> Result<Option<Catalog>> {
        let json: Option<String> =
            sqlx::query_scalar("SELECT value_json FROM service_settings WHERE setting_key='acp'")
                .fetch_optional(&self.pool)
                .await?;
        Ok(json.map(|s| serde_json::from_str(&s)).transpose()?)
    }

    pub(crate) async fn save_acp_catalog(&self, catalog: Option<&Catalog>) -> Result<()> {
        let _guard = self.writes.lock().await;
        if let Some(catalog) = catalog {
            sqlx::query("INSERT INTO service_settings(setting_key,value_json,updated_at_ms) VALUES ('acp',?,?) ON CONFLICT(setting_key) DO UPDATE SET value_json=excluded.value_json,updated_at_ms=excluded.updated_at_ms")
                .bind(serde_json::to_string(catalog)?)
                .bind(now_ms())
                .execute(&self.pool)
                .await?;
        } else {
            sqlx::query("DELETE FROM service_settings WHERE setting_key='acp'")
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }
}
