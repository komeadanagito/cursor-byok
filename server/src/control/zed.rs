//! Control endpoints and live synchronization for Zed and Delta native Agent takeover.

use axum::{extract::State, Extension, Json};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    api::byok::{public_models, PublicGatewayModel},
    local_app::zed,
    plugin::PluginRegistry,
    store::{ExternalApiSettings, Store, ZedHarnessSettings},
    Error, Result,
};

use super::{ControlService, InferenceAddress};

#[derive(Clone, Debug, Serialize)]
pub struct ZedHarnessStatus {
    pub enabled: bool,
    pub settings_applied: bool,
    pub default_model: String,
    pub effort: String,
    pub gateway_url: Option<String>,
    pub api_key: String,
    pub zed_installed: bool,
    pub zed_binary_path: Option<String>,
    pub zed_settings_path: String,
    pub delta_installed: bool,
    pub delta_binary_path: Option<String>,
    pub models: Vec<PublicGatewayModel>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct UpdateZedHarnessInput {
    pub enabled: bool,
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
}

pub async fn status(
    State(service): State<ControlService>,
    address: Option<Extension<InferenceAddress>>,
) -> Result<Json<ZedHarnessStatus>> {
    let gateway_url = resolve_gateway_url(&service, address).await?;
    Ok(Json(build_status(&service, gateway_url).await?))
}

pub async fn update(
    State(service): State<ControlService>,
    address: Option<Extension<InferenceAddress>>,
    Json(input): Json<UpdateZedHarnessInput>,
) -> Result<Json<ZedHarnessStatus>> {
    let gateway_url = resolve_gateway_url(&service, address).await?;
    let current = service.zed_harness_settings().await?;
    let next_default = input
        .default_model
        .unwrap_or_else(|| current.default_model.clone());
    let next_effort = input.effort.unwrap_or_else(|| current.effort.clone());
    let settings_path = zed::zed_settings_path()?;

    if input.enabled {
        let gw_url = gateway_url
            .clone()
            .ok_or_else(|| Error::Config("本地网关地址尚未就绪".into()))?;
        let models = service.public_gateway_models().await?;
        if models.is_empty() {
            return Err(Error::Config(
                "请先在 Grok Build 或插件配置中添加至少一个可用模型".into(),
            ));
        }
        let api_key = ensure_external_api_key(&service).await?;
        let outcome = zed::apply_zed_settings_at(
            &settings_path,
            &gw_url,
            &models,
            &next_default,
            &next_effort,
            current.saved_zed_default_model,
        )?;
        zed::sync_os_credentials(&gw_url, &api_key);
        service
            .set_zed_harness_settings(&ZedHarnessSettings {
                enabled: true,
                default_model: outcome.effective_default_model,
                effort: next_effort,
                saved_zed_default_model: outcome.saved_previous_default_model,
            })
            .await?;
    } else {
        zed::remove_zed_settings_at(&settings_path, current.saved_zed_default_model.as_ref())?;
        zed::clear_os_credentials(gateway_url.as_deref());
        service
            .set_zed_harness_settings(&ZedHarnessSettings {
                enabled: false,
                default_model: next_default,
                effort: next_effort,
                saved_zed_default_model: None,
            })
            .await?;
    }

    Ok(Json(build_status(&service, gateway_url).await?))
}

pub(crate) async fn refresh_if_enabled(store: &Store, plugins: &PluginRegistry) {
    let Ok(current) = store.zed_harness_settings().await else {
        return;
    };
    if !current.enabled {
        return;
    }
    let Ok(ports) = store.port_settings().await else {
        return;
    };
    if ports.inference_port == 0 {
        return;
    }
    let gateway_url = format!("http://127.0.0.1:{}/byok/v1", ports.inference_port);
    refresh_on_startup(store, plugins, &gateway_url).await;
}

pub(crate) async fn refresh_on_startup(store: &Store, plugins: &PluginRegistry, gateway_url: &str) {
    let Ok(current) = store.zed_harness_settings().await else {
        return;
    };
    if !current.enabled {
        return;
    }
    let Ok(settings_path) = zed::zed_settings_path() else {
        return;
    };
    let Ok(models) = public_models(store, plugins).await else {
        return;
    };
    if let Ok(ext) = store.external_api_settings().await {
        if ext.enabled && !ext.api_key.trim().is_empty() {
            zed::sync_os_credentials(gateway_url, &ext.api_key);
        }
    }
    match zed::apply_zed_settings_at(
        &settings_path,
        gateway_url,
        &models,
        &current.default_model,
        &current.effort,
        current.saved_zed_default_model.clone(),
    ) {
        Ok(outcome) => {
            if outcome.effective_default_model != current.default_model
                || outcome.saved_previous_default_model != current.saved_zed_default_model
            {
                let _ = store
                    .set_zed_harness_settings(&ZedHarnessSettings {
                        enabled: true,
                        default_model: outcome.effective_default_model,
                        effort: current.effort,
                        saved_zed_default_model: outcome.saved_previous_default_model,
                    })
                    .await;
            }
        }
        Err(error) => {
            tracing::warn!(%error, "failed to refresh Zed settings projection");
        }
    }
}

async fn resolve_gateway_url(
    service: &ControlService,
    address: Option<Extension<InferenceAddress>>,
) -> Result<Option<String>> {
    if let Some(Extension(addr)) = address {
        return Ok(Some(addr.local_client_url()));
    }
    let ports = service.ports().await?;
    Ok((ports.inference_port > 0)
        .then(|| format!("http://127.0.0.1:{}/byok/v1", ports.inference_port)))
}

async fn build_status(
    service: &ControlService,
    gateway_url: Option<String>,
) -> Result<ZedHarnessStatus> {
    let settings = service.zed_harness_settings().await?;
    let ext = service.external_api_settings().await?;
    let detection = zed::detect_editors()?;
    let models = service.public_gateway_models().await?;
    let settings_applied = gateway_url.as_deref().is_some_and(|url| {
        zed::settings_applied_at(std::path::Path::new(&detection.zed_settings_path), url)
    });
    let default_model = if !settings.default_model.is_empty()
        && models.iter().any(|m| {
            m.internal_id == settings.default_model || m.public_id == settings.default_model
        }) {
        settings.default_model
    } else {
        models
            .first()
            .map(|m| m.internal_id.clone())
            .unwrap_or_default()
    };

    Ok(ZedHarnessStatus {
        enabled: settings.enabled,
        settings_applied,
        default_model,
        effort: settings.effort,
        gateway_url,
        api_key: if ext.enabled {
            ext.api_key
        } else {
            String::new()
        },
        zed_installed: detection.zed_installed,
        zed_binary_path: detection.zed_binary_path,
        zed_settings_path: detection.zed_settings_path,
        delta_installed: detection.delta_installed,
        delta_binary_path: detection.delta_binary_path,
        models,
    })
}

async fn ensure_external_api_key(service: &ControlService) -> Result<String> {
    let current = service.external_api_settings().await?;
    if current.enabled && !current.api_key.trim().is_empty() {
        return Ok(current.api_key);
    }
    let key = if current.api_key.trim().is_empty() {
        format!("q1-{}", Uuid::new_v4().simple())
    } else {
        current.api_key
    };
    let saved = service
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: key,
        })
        .await?;
    Ok(saved.api_key)
}
