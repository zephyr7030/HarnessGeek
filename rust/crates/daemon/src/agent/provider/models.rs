//! The models a provider offers, from its own list endpoint (2026-12-02 references: OpenAI
//! `GET /models`, Anthropic `GET /v1/models`, Gemini `GET /models`). Each fills what its
//! service tells: OpenAI only names, Anthropic and Gemini also limits and thinking; the rest is
//! left for the user.

use super::{ProviderError, anthropic, error, join_url};
use crate::agent::settings::{Protocol, ThinkingStyle};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;

/// Pages read at most, so a provider that keeps paging cannot hold the request.
const PAGE_LIMIT: usize = 20;

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ListedModel {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vision: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingStyle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output: Option<u64>,
}

pub async fn list(
    client: &reqwest::Client,
    protocol: Protocol,
    base_url: &str,
    api_key: &str,
) -> Result<Vec<ListedModel>, ProviderError> {
    let mut models = Vec::new();
    let mut cursor: Option<String> = None;
    let openai_base = base_url.trim_end_matches('/');
    let (openai_list, native_chat_only) = match openai_base {
        "https://opencode.ai/inference/go/openai/v1" => (
            "https://opencode.ai/inference/go/v1/models".to_owned(),
            false,
        ),
        "https://opencode.ai/inference/openai/v1" => {
            ("https://opencode.ai/inference/v1/models".to_owned(), true)
        }
        _ => (join_url(base_url, "models"), false),
    };
    for _ in 0..PAGE_LIMIT {
        let request = match protocol {
            Protocol::Openai => client.get(&openai_list).bearer_auth(api_key),
            Protocol::Anthropic => {
                let after = cursor
                    .as_deref()
                    .map(|after| format!("&after_id={}", encode(after)))
                    .unwrap_or_default();
                client
                    .get(format!(
                        "{}?limit=1000{after}",
                        join_url(base_url, "v1/models")
                    ))
                    .header("x-api-key", api_key)
                    .header("anthropic-version", anthropic::API_VERSION)
            }
            Protocol::Gemini => {
                let token = cursor
                    .as_deref()
                    .map(|token| format!("&pageToken={}", encode(token)))
                    .unwrap_or_default();
                client
                    .get(format!(
                        "{}?pageSize=1000{token}",
                        join_url(base_url, "models")
                    ))
                    .header("x-goog-api-key", api_key)
            }
        };
        let response = request
            .send()
            .await
            .map_err(|failure| error::transport(&failure, super::Completion::default()))?;
        if !response.status().is_success() {
            return Err(super::status_error(response).await);
        }
        let page: Value = response
            .json()
            .await
            .map_err(|_| ProviderError::fatal("the provider's model list is not JSON"))?;
        cursor = match protocol {
            Protocol::Openai => {
                models.extend(
                    page["data"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|model| {
                            !native_chat_only
                                || model["api"]
                                    .as_object()
                                    .is_none_or(|api| api.contains_key("chat-completions"))
                        })
                        .filter_map(openai),
                );
                None
            }
            Protocol::Anthropic => {
                let data = page["data"].as_array().into_iter().flatten();
                models.extend(data.filter_map(anthropic_model));
                page["has_more"]
                    .as_bool()
                    .filter(|more| *more)
                    .and_then(|_| page["last_id"].as_str().map(str::to_owned))
            }
            Protocol::Gemini => {
                let data = page["models"].as_array().into_iter().flatten();
                models.extend(data.filter_map(gemini));
                page["nextPageToken"]
                    .as_str()
                    .filter(|token| !token.is_empty())
                    .map(str::to_owned)
            }
        };
        if cursor.is_none() {
            break;
        }
    }
    models.sort_by(|left, right| left.name.cmp(&right.name));
    models.dedup_by(|left, right| left.name == right.name);
    Ok(models)
}

/// A query value with everything but unreserved characters percent-encoded.
fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// Fills what a provider's own list left out from the model catalog the module ships
/// (`catalog/models.json`, made from models.dev at build time). A model matches a catalog entry
/// by its full id, or by the name after the author when only one entry has that name. The
/// provider's own answer always wins.
pub fn fill_from_catalog(models: &mut [ListedModel], protocol: Protocol, catalog: &Value) {
    let entries = catalog["models"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut by_id = HashMap::new();
    let mut by_name: HashMap<&str, Option<&Value>> = HashMap::new();
    for entry in entries {
        let Some(id) = entry["id"].as_str() else {
            continue;
        };
        by_id.insert(id, entry);
        let name = id.rsplit('/').next().unwrap_or(id);
        by_name
            .entry(name)
            .and_modify(|found| *found = None)
            .or_insert(Some(entry));
    }
    for model in models {
        let Some(entry) = by_id
            .get(model.name.as_str())
            .copied()
            .or_else(|| by_name.get(model.name.as_str()).copied().flatten())
        else {
            continue;
        };
        model.context_window = model.context_window.or(entry["context"].as_u64());
        // Some entries give the whole window as the output limit; settings need room for input,
        // so such a value is left for the user to fill.
        model.max_output = model
            .max_output
            .or(entry["output"].as_u64().filter(|output| {
                model
                    .context_window
                    .is_some_and(|context| *output < context)
            }));
        model.vision = model.vision.or(entry["vision"].as_bool());
        // Anthropic and Gemini lists name their own thinking; only OpenAI-style ones lack it.
        if model.thinking.is_none() && protocol == Protocol::Openai {
            model.thinking = entry["reasoning"]
                .as_bool()
                .map(|reasons| reasoning_style(reasons, &model.name));
        }
    }
}

/// The thinking style of an OpenAI-protocol model: DeepSeek takes `thinking: {type}`, other
/// reasoning models `reasoning_effort`.
fn reasoning_style(reasons: bool, name: &str) -> ThinkingStyle {
    match reasons {
        false => ThinkingStyle::None,
        true if name.contains("deepseek") => ThinkingStyle::ThinkingType,
        true => ThinkingStyle::ReasoningEffort,
    }
}

/// An OpenAI list entry. Plain OpenAI gives only the id; gateways such as OpenCode Go add a
/// `type`, `limit`, `modalities` and `capabilities`, which are used when present.
fn openai(model: &Value) -> Option<ListedModel> {
    if model["type"].as_str().is_some_and(|kind| kind != "chat") {
        return None;
    }
    let name = model["id"].as_str()?.to_owned();
    let vision = model["modalities"]["input"].as_array().map(|inputs| {
        inputs
            .iter()
            .filter_map(Value::as_str)
            .any(|input| input.starts_with("image"))
    });
    let thinking = supported(&model["capabilities"]["reasoning"])
        .map(|reasons| reasoning_style(reasons, &name));
    Some(ListedModel {
        vision,
        thinking,
        context_window: model["limit"]["context"].as_u64(),
        max_output: model["limit"]["output"].as_u64(),
        name,
    })
}

/// A capability Anthropic reports either as a flag or as `{supported: flag}`.
fn supported(value: &Value) -> Option<bool> {
    value.as_bool().or_else(|| value["supported"].as_bool())
}

fn anthropic_model(model: &Value) -> Option<ListedModel> {
    let capabilities = &model["capabilities"];
    let thinking = &capabilities["thinking"];
    let style = if supported(&thinking["types"]["adaptive"]) == Some(true) {
        Some(ThinkingStyle::Adaptive)
    } else if supported(&thinking["types"]["enabled"]) == Some(true)
        || supported(thinking) == Some(true)
    {
        Some(ThinkingStyle::BudgetTokens)
    } else if thinking.is_null() {
        None
    } else {
        Some(ThinkingStyle::None)
    };
    Some(ListedModel {
        name: model["id"].as_str()?.to_owned(),
        vision: supported(&capabilities["image_input"]),
        thinking: style,
        context_window: model["max_input_tokens"].as_u64(),
        max_output: model["max_tokens"].as_u64(),
    })
}

fn gemini(model: &Value) -> Option<ListedModel> {
    let generates = model["supportedGenerationMethods"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|method| method == "generateContent");
    if !generates {
        return None;
    }
    let name = model["name"]
        .as_str()?
        .trim_start_matches("models/")
        .to_owned();
    // `thinkingLevel` is for Gemini 3 and later and refused by earlier models.
    let thinking = model["thinking"].as_bool().map(|thinks| match thinks {
        false => ThinkingStyle::None,
        true if name.starts_with("gemini-2") => ThinkingStyle::ThinkingBudget,
        true => ThinkingStyle::ThinkingLevel,
    });
    Some(ListedModel {
        vision: name.starts_with("gemini-").then_some(true),
        thinking,
        context_window: model["inputTokenLimit"].as_u64(),
        max_output: model["outputTokenLimit"].as_u64(),
        name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_catalog_fills_only_what_the_provider_left_out() {
        let catalog = json!({"models": [
            {"id": "openai/gpt-x", "context": 400_000, "output": 128_000, "vision": true, "reasoning": true},
            {"id": "deepseek/deepseek-v9", "context": 1_000_000, "output": 64_000, "vision": false, "reasoning": true},
            {"id": "a/twin", "context": 1}, {"id": "b/twin", "context": 2},
            {"id": "alibaba/whole-window", "context": 32_768, "output": 32_768},
        ]});
        let mut models = vec![
            ListedModel {
                name: "gpt-x".into(),
                ..ListedModel::default()
            },
            ListedModel {
                name: "deepseek/deepseek-v9".into(),
                max_output: Some(8_000),
                ..ListedModel::default()
            },
            ListedModel {
                name: "twin".into(),
                ..ListedModel::default()
            },
        ];
        fill_from_catalog(&mut models, Protocol::Openai, &catalog);
        assert_eq!(
            (
                models[0].context_window,
                models[0].max_output,
                models[0].vision,
                models[0].thinking
            ),
            (
                Some(400_000),
                Some(128_000),
                Some(true),
                Some(ThinkingStyle::ReasoningEffort)
            )
        );
        assert_eq!(models[1].max_output, Some(8_000));
        assert_eq!(models[1].thinking, Some(ThinkingStyle::ThinkingType));
        // An output limit as large as the window is not taken: settings would refuse it.
        let mut whole = vec![ListedModel {
            name: "whole-window".into(),
            ..ListedModel::default()
        }];
        fill_from_catalog(&mut whole, Protocol::Openai, &catalog);
        assert_eq!(
            (whole[0].context_window, whole[0].max_output),
            (Some(32_768), None)
        );
        // Two authors share the name: no guess.
        assert_eq!(models[2].context_window, None);
    }

    #[test]
    fn each_service_fills_what_it_tells() {
        assert_eq!(
            openai(&json!({"id": "gpt-x", "object": "model"})).unwrap(),
            ListedModel {
                name: "gpt-x".into(),
                ..ListedModel::default()
            }
        );
        let go = openai(&json!({
            "id": "deepseek-v4.1-flash", "type": "chat", "limit": {"context": 1_000_000, "output": 384_000},
            "modalities": {"input": ["text", "image/png"]}, "capabilities": {"reasoning": {"supported": true}},
        }))
        .unwrap();
        assert_eq!(go.thinking, Some(ThinkingStyle::ThinkingType));
        assert_eq!(
            (go.vision, go.context_window, go.max_output),
            (Some(true), Some(1_000_000), Some(384_000))
        );
        assert!(openai(&json!({"id": "text-embedding-3-small", "type": "embedding"})).is_none());
        let claude = anthropic_model(&json!({
            "id": "claude-opus-5-5", "max_input_tokens": 1_000_000, "max_tokens": 128_000,
            "capabilities": {"image_input": {"supported": true}, "thinking": {"supported": true, "types": {"adaptive": {"supported": true}}}},
        }))
        .unwrap();
        assert_eq!(claude.thinking, Some(ThinkingStyle::Adaptive));
        assert_eq!(
            (claude.vision, claude.context_window, claude.max_output),
            (Some(true), Some(1_000_000), Some(128_000))
        );
        let flash = gemini(&json!({
            "name": "models/gemini-2.5-flash", "inputTokenLimit": 1_048_576, "outputTokenLimit": 65_536,
            "supportedGenerationMethods": ["generateContent", "countTokens"], "thinking": true,
        }))
        .unwrap();
        assert_eq!(flash.name, "gemini-2.5-flash");
        assert_eq!(flash.thinking, Some(ThinkingStyle::ThinkingBudget));
        assert!(gemini(&json!({"name": "models/embedding-001", "supportedGenerationMethods": ["embedContent"]})).is_none());
    }
}
