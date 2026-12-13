//! Lists configured built-in and plugin models exposed on the external API.
use std::collections::HashSet;

use serde::Serialize;
use serde_json::{json, Value};

use crate::{
    model::{ModelConfig, ModelType},
    plugin::{PluginModelDescriptor, PluginRegistry},
    store::Store,
    Result,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PublicGatewayModel {
    pub public_id: String,
    pub internal_id: String,
    pub display_name: String,
    pub group_name: String,
    pub is_plugin: bool,
    pub plugin_id: Option<String>,
    pub supports_images: bool,
    pub context_window_tokens: Option<u64>,
    pub max_output_tokens: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ListedModel {
    pub public_id: String,
    pub internal_id: String,
    pub display_name: String,
    pub plugin_id: Option<String>,
    pub upstream_model_id: String,
}

pub(crate) async fn public_models(
    store: &Store,
    plugins: &PluginRegistry,
) -> Result<Vec<PublicGatewayModel>> {
    let configured = store.configured_models().await?;
    let plugin_models = plugins.configured_models().await;
    Ok(collect_public(configured, plugin_models))
}

pub(crate) fn collect_public(
    mut configured: Vec<ModelConfig>,
    plugin_models: Vec<PluginModelDescriptor>,
) -> Vec<PublicGatewayModel> {
    let mut models = Vec::new();
    let mut ids = HashSet::new();
    configured.sort_by(|left, right| {
        left.sort_order
            .cmp(&right.sort_order)
            .then_with(|| left.display_name.cmp(&right.display_name))
            .then_with(|| left.model_hash.cmp(&right.model_hash))
    });
    for model in configured {
        let group = model_group_label(&model);
        let public_id = format!("{group}/{}", model.model_id);
        if ids.insert(public_id.clone()) {
            let max_output_tokens = match model.model_type {
                ModelType::Anthropic => model.anthropic_max_tokens,
                ModelType::OpenAi => model.max_completion_tokens,
            };
            models.push(PublicGatewayModel {
                public_id,
                internal_id: model.model_hash,
                display_name: model.display_name,
                group_name: group,
                is_plugin: false,
                plugin_id: None,
                supports_images: model.supports_images,
                context_window_tokens: model.context_window_tokens,
                max_output_tokens,
            });
        }
    }
    for model in plugin_models {
        let public_id = plugin_public_id(&model, &ids);
        if ids.insert(public_id.clone()) {
            models.push(PublicGatewayModel {
                public_id,
                internal_id: model.id,
                display_name: model.display_name,
                group_name: model.plugin_name,
                is_plugin: true,
                plugin_id: Some(model.plugin_id),
                supports_images: model.images,
                context_window_tokens: None,
                max_output_tokens: model.max_output_tokens,
            });
        }
    }
    models
}

fn plugin_public_id(model: &PluginModelDescriptor, used_ids: &HashSet<String>) -> String {
    let provider = model.provider_id.trim();
    let group = if !provider.is_empty() && provider != "default" {
        provider
    } else if !model.plugin_name.trim().is_empty() {
        model.plugin_name.trim()
    } else {
        model
            .plugin_id
            .rsplit('.')
            .next()
            .filter(|segment| !segment.is_empty())
            .unwrap_or(&model.plugin_id)
    };
    let candidate = format!("{group}/{}", model.model_id);
    if !used_ids.contains(&candidate) {
        return candidate;
    }
    let plugin_label = model.plugin_name.trim();
    if !plugin_label.is_empty() && plugin_label != group {
        let qualified = format!("{plugin_label}/{group}/{}", model.model_id);
        if !used_ids.contains(&qualified) {
            return qualified;
        }
    }
    model.id.clone()
}

fn model_group_label(model: &ModelConfig) -> String {
    model
        .group_name
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            url::Url::parse(&model.base_url)
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned))
                .unwrap_or_else(|| model.base_url.clone())
        })
}

pub(super) async fn list(store: &Store, plugins: &PluginRegistry) -> Result<Vec<ListedModel>> {
    let configured = store.configured_models().await?;
    let plugin_models = plugins.configured_models().await;
    Ok(collect(configured, plugin_models))
}

pub(super) fn collect(
    mut configured: Vec<ModelConfig>,
    plugin_models: Vec<PluginModelDescriptor>,
) -> Vec<ListedModel> {
    let mut models = Vec::new();
    let mut ids = HashSet::new();
    configured.sort_by(|left, right| {
        left.sort_order
            .cmp(&right.sort_order)
            .then_with(|| left.display_name.cmp(&right.display_name))
            .then_with(|| left.model_hash.cmp(&right.model_hash))
    });
    for model in configured {
        let group = model_group_label(&model);
        let public_id = format!("{group}/{}", model.model_id);
        if ids.insert(public_id.clone()) {
            models.push(ListedModel {
                public_id,
                internal_id: model.model_hash,
                display_name: model.display_name,
                plugin_id: None,
                upstream_model_id: model.model_id,
            });
        }
    }
    for model in plugin_models {
        let public_id = plugin_public_id(&model, &ids);
        if ids.insert(public_id.clone()) {
            models.push(ListedModel {
                public_id,
                internal_id: model.id,
                display_name: model.display_name,
                plugin_id: Some(model.plugin_id),
                upstream_model_id: model.model_id,
            });
        }
    }
    models
}

pub(super) fn response(models: &[ListedModel]) -> Value {
    json!({"object":"list","data":models.iter().map(|model| json!({
        "id":model.public_id,"object":"model","created":0,"owned_by":"cursor-byok",
        "name":model.display_name
    })).collect::<Vec<_>>()})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_models_expose_compact_provider_prefixed_public_ids_and_keep_internal_routing_ids() {
        let listed = collect(
            Vec::new(),
            vec![
                PluginModelDescriptor {
                    id:
                        "plugin:dev.cursorbyok.examples.grok-auth/grok/grok-4.20-0309-non-reasoning"
                            .into(),
                    plugin_id: "dev.cursorbyok.examples.grok-auth".into(),
                    plugin_name: "Grok".into(),
                    provider_id: "grok".into(),
                    model_id: "grok-4.20-0309-non-reasoning".into(),
                    display_name: "Grok 4.20 0309 Non Reasoning".into(),
                    description: None,
                    icon: String::new(),
                    provider_type: "openai".into(),
                    max_output_tokens: Some(32_768),
                    images: true,
                    enabled: true,
                },
                PluginModelDescriptor {
                    id: "plugin:dev.cursorbyok.plugins.zcode/default/glm-5.3".into(),
                    plugin_id: "dev.cursorbyok.plugins.zcode".into(),
                    plugin_name: "ZCode".into(),
                    provider_id: "default".into(),
                    model_id: "glm-5.3".into(),
                    display_name: "GLM-5.3".into(),
                    description: None,
                    icon: String::new(),
                    provider_type: "openai".into(),
                    max_output_tokens: None,
                    images: false,
                    enabled: true,
                },
            ],
        );
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].public_id, "grok/grok-4.20-0309-non-reasoning");
        assert_eq!(
            listed[0].internal_id,
            "plugin:dev.cursorbyok.examples.grok-auth/grok/grok-4.20-0309-non-reasoning"
        );
        assert_eq!(
            listed[0].plugin_id.as_deref(),
            Some("dev.cursorbyok.examples.grok-auth")
        );
        assert_eq!(listed[0].upstream_model_id, "grok-4.20-0309-non-reasoning");

        assert_eq!(listed[1].public_id, "ZCode/glm-5.3");
        assert_eq!(
            listed[1].internal_id,
            "plugin:dev.cursorbyok.plugins.zcode/default/glm-5.3"
        );
    }
}
