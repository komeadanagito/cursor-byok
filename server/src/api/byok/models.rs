//! Lists configured built-in and plugin models exposed on the external API.
use std::collections::HashSet;

use serde_json::{json, Value};

use crate::{
    model::ModelConfig,
    plugin::{PluginModelDescriptor, PluginRegistry},
    store::Store,
    Result,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ListedModel {
    pub public_id: String,
    pub internal_id: String,
    pub display_name: String,
    pub plugin_id: Option<String>,
    pub upstream_model_id: String,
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
        let group = model
            .group_name
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                url::Url::parse(&model.base_url)
                    .ok()
                    .and_then(|url| url.host_str().map(str::to_owned))
                    .unwrap_or_else(|| model.base_url.clone())
            });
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
        let public_id = model.id.clone();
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
    fn plugin_models_expose_canonical_slash_ids_without_colon_shim() {
        let listed = collect(
            Vec::new(),
            vec![PluginModelDescriptor {
                id: "plugin:dev.cursorbyok.examples.codex-auth/codex/gpt-5.4".into(),
                plugin_id: "dev.cursorbyok.examples.codex-auth".into(),
                plugin_name: "Codex".into(),
                provider_id: "codex".into(),
                model_id: "gpt-5.4".into(),
                display_name: "GPT-5.4".into(),
                description: None,
                icon: String::new(),
                provider_type: "openai".into(),
                max_output_tokens: Some(32_768),
                images: true,
                enabled: true,
            }],
        );
        assert_eq!(listed.len(), 1);
        assert_eq!(
            listed[0].public_id,
            "plugin:dev.cursorbyok.examples.codex-auth/codex/gpt-5.4"
        );
        assert_eq!(listed[0].public_id, listed[0].internal_id);
        assert_eq!(
            listed[0].plugin_id.as_deref(),
            Some("dev.cursorbyok.examples.codex-auth")
        );
        assert_eq!(listed[0].upstream_model_id, "gpt-5.4");
    }
}
