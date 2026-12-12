//! Handles base64 requests for workspace indexing and one-shot searches.

use std::path::PathBuf;

use base64::{engine::general_purpose::STANDARD, Engine};
use semble_core::{ContentType, SearchEngine, SearchRequest, SembleConfig};
use serde::{de::DeserializeOwned, Deserialize, Serialize};

// A minified line would otherwise push one snippet past what Cursor keeps of a
// command's output, and a cut-off line is no longer JSON.
pub(crate) const MAX_SNIPPET_CHARS: usize = 2_000;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub query: String,
    pub root: PathBuf,
    pub top_k: usize,
    #[serde(default)]
    pub content: Vec<ContentType>,
}

#[derive(Debug, Serialize)]
pub struct Response {
    pub results: Vec<Location>,
}

#[derive(Debug, Serialize)]
pub struct Location {
    pub path: PathBuf,
    pub start_line: usize,
    pub end_line: usize,
    pub score: f32,
    pub content: String,
}

/// The request is base64 because it travels through the user's login shell.
pub fn decode(argument: &str) -> Result<Request, String> {
    let request: Request = decode_json(argument)?;
    validate_root(&request.root)?;
    Ok(request)
}

fn decode_json<T: DeserializeOwned>(argument: &str) -> Result<T, String> {
    let json = STANDARD
        .decode(argument)
        .map_err(|error| format!("search request is not base64: {error}"))?;
    serde_json::from_slice(&json)
        .map_err(|error| format!("search request is not valid JSON: {error}"))
}

fn validate_root(root: &std::path::Path) -> Result<(), String> {
    if !root.is_absolute() {
        return Err(format!(
            "search root must be an absolute path, got `{}`",
            root.display()
        ));
    }
    if !root.is_dir() {
        return Err(format!(
            "search root is not a directory: `{}`",
            root.display()
        ));
    }
    Ok(())
}

pub fn run(argument: &str) -> Result<String, String> {
    let request = decode(argument)?;
    search(&engine(), request)
}

pub fn index(argument: &str) -> Result<(), String> {
    let root: PathBuf = decode_json(argument)?;
    validate_root(&root)?;
    engine()
        .refresh(&root, &[])
        .map_err(|error| error.to_string())?;
    Ok(())
}

fn engine() -> SearchEngine {
    SearchEngine::with_default_model(SembleConfig::default())
}

pub fn search(engine: &SearchEngine, request: Request) -> Result<String, String> {
    let mut query = SearchRequest::new(request.query, &request.root);
    query.top_k = request.top_k;
    query.content = request.content;
    let found = engine.search(query).map_err(|error| error.to_string())?;
    let results = found
        .results
        .into_iter()
        .map(|result| Location {
            path: request.root.join(result.file_path),
            start_line: result.start_line,
            end_line: result.end_line,
            score: result.score,
            content: result
                .content
                .unwrap_or_default()
                .chars()
                .take(MAX_SNIPPET_CHARS)
                .collect(),
        })
        .collect();
    serde_json::to_string(&Response { results }).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use std::{fs, sync::Arc};

    use semble_core::Embedder;

    use super::*;

    struct LengthEmbedder;

    impl Embedder for LengthEmbedder {
        fn id(&self) -> &str {
            "length-v1"
        }

        fn dimensions(&self) -> usize {
            1
        }

        fn encode(&self, texts: &[String]) -> semble_core::Result<Vec<Vec<f32>>> {
            Ok(texts.iter().map(|_| vec![1.0]).collect())
        }
    }

    fn encoded(value: serde_json::Value) -> String {
        STANDARD.encode(value.to_string())
    }

    fn workspace(body: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("auth.rs"), body).unwrap();
        dir
    }

    fn found(body: &str) -> (tempfile::TempDir, serde_json::Value) {
        let source = workspace(body);
        let cache = tempfile::tempdir().unwrap();
        let engine =
            SearchEngine::with_embedder(SembleConfig::new(cache.path()), Arc::new(LengthEmbedder));
        let request = decode(&encoded(serde_json::json!({
            "query": "verify token", "root": source.path(), "top_k": 1
        })))
        .unwrap();
        let line = search(&engine, request).unwrap();
        assert!(!line.contains('\n'), "{line}");
        (source, serde_json::from_str(&line).unwrap())
    }

    #[test]
    fn cursor_wire_request_finds_chinese_workspace_rules_without_including_configs() {
        let source = workspace("fn noise() {}\n");
        let cache = tempfile::tempdir().unwrap();
        fs::create_dir_all(source.path().join(".agents/skills/a")).unwrap();
        fs::write(
            source.path().join(".agents/skills/a/SKILL.md"),
            "# 维护\n释放空闲页，保留检查点。\n",
        )
        .unwrap();
        fs::write(
            source.path().join("manifest.json"),
            r#"{"检查点":"释放空闲页"}"#,
        )
        .unwrap();
        fs::write(source.path().join("hidden.md"), "空闲页 空闲页 空闲页").unwrap();
        fs::write(source.path().join(".cursorignore"), "hidden.md\n").unwrap();
        fs::write(
            source.path().join(".agents/AGENTS.md"),
            "# Rules\nOther rules.\n",
        )
        .unwrap();
        let engine =
            SearchEngine::with_embedder(SembleConfig::new(cache.path()), Arc::new(LengthEmbedder));
        let mut wire = serde_json::json!({"root": source.path(), "query": "空闲页", "top_k": 5});
        for explicit_scope in [false, true] {
            if explicit_scope {
                wire["content"] = serde_json::json!(["code", "docs"]);
            }
            let request = decode(&encoded(wire.clone())).unwrap();
            let json: serde_json::Value =
                serde_json::from_str(&search(&engine, request).unwrap()).unwrap();
            let hits = json["results"].as_array().unwrap();
            assert_eq!(
                hits[0]["path"].as_str().unwrap(),
                source
                    .path()
                    .join(".agents/skills/a/SKILL.md")
                    .to_str()
                    .unwrap()
            );
            assert!(!hits.iter().any(|hit| {
                let path = hit["path"].as_str().unwrap();
                path.ends_with(".json") || path.ends_with("hidden.md")
            }));
        }
    }

    #[test]
    fn a_result_names_an_absolute_path_and_one_based_lines() {
        let (source, response) = found("fn authenticate() {\n    verify_token();\n}\n");
        let first = &response["results"][0];
        assert_eq!(
            first["path"].as_str().unwrap(),
            source.path().join("auth.rs").to_str().unwrap()
        );
        assert_eq!(first["start_line"], 1);
        assert!(first["content"].as_str().unwrap().contains("verify_token"));
    }

    #[test]
    fn one_very_long_line_does_not_grow_the_output_without_bound() {
        let (_source, response) = found(&format!(
            "fn verify_token() {{ let x = \"{}\"; }}\n",
            "y".repeat(50_000)
        ));
        for result in response["results"].as_array().unwrap() {
            assert!(result["content"].as_str().unwrap().chars().count() <= MAX_SNIPPET_CHARS);
        }
    }

    #[test]
    fn malformed_requests_name_what_is_wrong() {
        assert!(decode("%%%").unwrap_err().contains("not base64"));
        assert!(decode(&STANDARD.encode("{"))
            .unwrap_err()
            .contains("not valid JSON"));
        let relative = encoded(serde_json::json!({"query": "a", "root": "src", "top_k": 1}));
        assert!(decode(&relative).unwrap_err().contains("absolute path"));
        let gone = tempfile::tempdir().unwrap().path().join("gone");
        let missing = encoded(serde_json::json!({"query": "a", "root": gone, "top_k": 1}));
        assert!(decode(&missing).unwrap_err().contains("not a directory"));
    }
}
