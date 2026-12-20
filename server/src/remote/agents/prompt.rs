//! Translates validated images into each CLI's native user-message blocks.
use std::sync::Arc;

use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::AgentKind;
use crate::remote::images::Image;

#[derive(Clone, Copy)]
pub(in crate::remote) struct Prompt<'a> {
    pub text: &'a str,
    pub images: &'a [Arc<Image>],
    pub grant: &'a CancellationToken,
}

impl<'a> Prompt<'a> {
    // A queued message can lose its grant while the CLI resumes or changes models.
    pub(super) fn authorize(self) -> crate::Result<()> {
        if self.grant.is_cancelled() {
            return Err(crate::Error::Config(
                "agent message authorization expired before dispatch".into(),
            ));
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn text(text: &'a str) -> Self {
        static GRANT: std::sync::LazyLock<CancellationToken> =
            std::sync::LazyLock::new(CancellationToken::new);
        Self {
            text,
            images: &[],
            grant: &GRANT,
        }
    }

    // Port of T3 Code CodexAdapter.toCodexInput, ClaudeAdapter user content,
    // and AntigravityAcpSupport.buildAntigravityPrompt.
    pub(super) fn content(self, agent: AgentKind) -> Value {
        if agent == AgentKind::ClaudeCode && self.images.is_empty() {
            return json!(self.text);
        }
        let mut blocks = Vec::new();
        if !self.text.is_empty() {
            blocks.push(json!({"type":"text","text":self.text}));
        }
        for image in self.images {
            let data = image.encoded();
            let mime = image.mime();
            blocks.push(match agent {
                AgentKind::Codex => {
                    json!({"type":"image","url":format!("data:{mime};base64,{data}")})
                }
                AgentKind::ClaudeCode => {
                    json!({"type":"image","source":{"type":"base64","media_type":mime,"data":data}})
                }
                AgentKind::Antigravity => json!({"type":"image","mimeType":mime,"data":data}),
            });
        }
        Value::Array(blocks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::images::Uploads;
    use base64::{engine::general_purpose::STANDARD, Engine};

    #[tokio::test]
    async fn native_image_blocks_preserve_bytes_across_all_three_cli_protocols() {
        let mut data = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(2, 2)
            .write_to(&mut data, image::ImageFormat::Jpeg)
            .unwrap();
        let encoded = STANDARD.encode(data.into_inner());
        let mut uploads = Uploads::default();
        let id = uuid::Uuid::new_v4().to_string();
        let chunk = serde_json::from_value(
            json!({"id":id,"offset":0,"mimeType":"image/jpeg","data":encoded,"final":true}),
        )
        .unwrap();
        uploads.append(chunk).await.unwrap();
        let images = uploads.resolve(&[id]).unwrap();
        let prompt = Prompt {
            images: &images,
            ..Prompt::text("look")
        };
        let text = json!({"type":"text","text":"look"});
        assert_eq!(
            prompt.content(AgentKind::ClaudeCode),
            json!([text,{"type":"image","source":{"type":"base64","media_type":"image/jpeg","data":encoded}}])
        );
        assert_eq!(
            prompt.content(AgentKind::Codex),
            json!([text,{"type":"image","url":format!("data:image/jpeg;base64,{encoded}")}])
        );
        assert_eq!(
            prompt.content(AgentKind::Antigravity),
            json!([text,{"type":"image","mimeType":"image/jpeg","data":encoded}])
        );
        let only = Prompt {
            images: &images,
            ..Prompt::text("")
        };
        for agent in [
            AgentKind::ClaudeCode,
            AgentKind::Codex,
            AgentKind::Antigravity,
        ] {
            let content = only.content(agent);
            assert_eq!(content.as_array().unwrap().len(), 1);
            assert_eq!(content[0]["type"], "image");
        }
    }
}
