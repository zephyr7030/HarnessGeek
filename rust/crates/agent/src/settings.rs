//! Provider and model settings (architecture.md §4.1, §5.2 `config/providers.json`).

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    /// OpenAI Chat Completions, including DeepSeek and other compatible services.
    Openai,
    /// Anthropic Messages.
    Anthropic,
}

/// How the thinking switch maps onto a request (architecture.md §4.1).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThinkingStyle {
    None,
    /// DeepSeek `thinking: {type}`.
    ThinkingType,
    /// OpenAI-compatible `reasoning_effort`.
    ReasoningEffort,
    /// Anthropic adaptive thinking (Claude 4.7 and later).
    Adaptive,
    /// Anthropic `budget_tokens` (older models and compatible services).
    BudgetTokens,
}

impl ThinkingStyle {
    /// Whether a model of `protocol` can be configured with this style.
    pub const fn fits(self, protocol: Protocol) -> bool {
        match self {
            Self::None => true,
            Self::ThinkingType | Self::ReasoningEffort => matches!(protocol, Protocol::Openai),
            Self::Adaptive | Self::BudgetTokens => matches!(protocol, Protocol::Anthropic),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelSpec {
    pub name: String,
    pub vision: bool,
    pub thinking: ThinkingStyle,
    pub context_window: u64,
    pub max_output: u64,
}

/// What one request needs to reach one model.
#[derive(Clone, Copy, Debug)]
pub struct Endpoint<'a> {
    pub protocol: Protocol,
    /// OpenAI: up to and including the version path (`https://api.openai.com/v1`);
    /// Anthropic: without it (`https://api.anthropic.com`), as the official SDKs take them.
    pub base_url: &'a str,
    pub api_key: &'a str,
    pub model: &'a ModelSpec,
}
