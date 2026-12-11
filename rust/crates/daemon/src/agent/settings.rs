//! Settings and providers (architecture.md §4.1, §5.2: `config/settings.json`,
//! `config/providers.json`). Every default lives here and nowhere else.

use crate::tools::error::ErrorCode;
use crate::tools::error::ToolError;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const SETTINGS_FILE: &str = "settings.json";
const PROVIDERS_FILE: &str = "providers.json";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    /// OpenAI Chat Completions, including DeepSeek and other compatible services.
    Openai,
    /// Anthropic Messages.
    Anthropic,
    /// Google Gemini `streamGenerateContent`.
    Gemini,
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
    /// Gemini 3 and later `thinkingLevel`.
    ThinkingLevel,
    /// Gemini 2.5 `thinkingBudget`.
    ThinkingBudget,
}

impl ThinkingStyle {
    /// Whether a model of `protocol` can be configured with this style.
    pub const fn fits(self, protocol: Protocol) -> bool {
        match self {
            Self::None => true,
            Self::ThinkingType | Self::ReasoningEffort => matches!(protocol, Protocol::Openai),
            Self::Adaptive | Self::BudgetTokens => matches!(protocol, Protocol::Anthropic),
            Self::ThinkingLevel | Self::ThinkingBudget => matches!(protocol, Protocol::Gemini),
        }
    }
}

/// Default per-model thinking switch (architecture.md §4.1). Models whose thinking style is
/// `None` ignore this switch. Defined here and nowhere else (AGENTS.md §2.3).
pub const DEFAULT_THINKING_ENABLED: bool = true;

pub const fn default_thinking_enabled() -> bool {
    DEFAULT_THINKING_ENABLED
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelSpec {
    pub name: String,
    pub vision: bool,
    pub thinking: ThinkingStyle,
    #[serde(default = "default_thinking_enabled")]
    pub thinking_enabled: bool,
    pub context_window: u64,
    pub max_output: u64,
}

impl ModelSpec {
    pub fn has_limits(&self) -> bool {
        self.max_output > 0 && self.max_output < self.context_window
    }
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

/// `config/settings.json`. A missing file or field takes the default.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// `provider/model`; absent: the first model of the first provider.
    pub default_model: Option<String>,
    /// `provider/model` for summaries. Not read and not offered in the App: summaries use the
    /// session's own model (owner, 2026-12-02); kept for when a summary model returns.
    pub summary_model: Option<String>,
    pub clear_trigger_tokens: u64,
    pub keep_tool_results: u32,
    pub clear_at_least_tokens: u64,
    pub summary_trigger_tokens: u64,
    pub summary_keep_tokens: u64,
    pub foreground_wait_seconds: u64,
    pub screenshot_retention_days: u32,
    pub disabled_skills: Vec<String>,
    pub notifications: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            default_model: None,
            summary_model: None,
            clear_trigger_tokens: 100_000,
            keep_tool_results: 3,
            clear_at_least_tokens: 20_000,
            summary_trigger_tokens: 150_000,
            summary_keep_tokens: 15_000,
            foreground_wait_seconds: 120,
            screenshot_retention_days: 7,
            disabled_skills: Vec::new(),
            notifications: true,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    pub name: String,
    pub protocol: Protocol,
    pub base_url: String,
    /// Written by the App, never read back by it (architecture.md §5.2).
    pub api_key: String,
    pub models: Vec<ModelSpec>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Providers(pub Vec<ProviderConfig>);

impl Providers {
    /// The provider and model a `provider/model` reference names.
    pub fn resolve(&self, reference: &str) -> Option<(&ProviderConfig, &ModelSpec)> {
        let (provider, model) = reference.split_once('/')?;
        let provider = self.0.iter().find(|candidate| candidate.name == provider)?;
        let model = provider
            .models
            .iter()
            .find(|candidate| candidate.name == model && candidate.has_limits())?;
        Some((provider, model))
    }

    /// The first configured model, the default when settings name none.
    pub fn first(&self) -> Option<String> {
        self.0.iter().find_map(|provider| {
            provider
                .models
                .iter()
                .find(|model| model.has_limits())
                .map(|model| format!("{}/{}", provider.name, model.name))
        })
    }

    pub fn validate(&self) -> Result<(), ToolError> {
        let invalid = ToolError::invalid;
        for (index, provider) in self.0.iter().enumerate() {
            if provider.name.is_empty() || provider.name.contains('/') {
                return Err(invalid("a provider name is empty or contains '/'"));
            }
            if self.0[..index]
                .iter()
                .any(|other| other.name == provider.name)
            {
                return Err(invalid("two providers share a name"));
            }
            if !(provider.base_url.starts_with("https://")
                || provider.base_url.starts_with("http://"))
            {
                return Err(invalid("a provider address is not an http(s) URL"));
            }
            for (position, model) in provider.models.iter().enumerate() {
                if model.name.is_empty()
                    || provider.models[..position]
                        .iter()
                        .any(|other| other.name == model.name)
                {
                    return Err(invalid("a model name is empty or repeated"));
                }
                if !model.thinking.fits(provider.protocol) {
                    return Err(invalid(
                        "a model's thinking style does not fit its protocol",
                    ));
                }
                if model.context_window > 0 && model.max_output > 0 && !model.has_limits() {
                    return Err(invalid(
                        "a model needs a context window larger than its maximum output",
                    ));
                }
            }
        }
        Ok(())
    }
}

/// `config/` under the data root.
pub struct ConfigStore {
    base: PathBuf,
    config: PathBuf,
}

impl ConfigStore {
    pub fn new(base: &Path) -> Self {
        Self {
            base: base.to_path_buf(),
            config: base.join("config"),
        }
    }

    pub fn settings(&self) -> Result<Settings, ToolError> {
        self.read(SETTINGS_FILE)
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<(), ToolError> {
        self.write(SETTINGS_FILE, settings)
    }

    pub fn providers(&self) -> Result<Providers, ToolError> {
        self.read(PROVIDERS_FILE)
    }

    pub fn save_providers(&self, providers: &Providers) -> Result<(), ToolError> {
        providers.validate()?;
        self.write(PROVIDERS_FILE, providers)
    }

    fn read<T: Default + serde::de::DeserializeOwned>(&self, name: &str) -> Result<T, ToolError> {
        let path = self.config.join(name);
        match crate::agent::store::read_json(&path) {
            Ok(Some(value)) => Ok(value),
            Ok(None) => Ok(T::default()),
            Err(_) => Err(ToolError::new(
                ErrorCode::IoError,
                "a configuration file is corrupt",
            )),
        }
    }

    fn write<T: Serialize>(&self, name: &str, value: &T) -> Result<(), ToolError> {
        crate::agent::store::create_directory(&self.base, &self.config)?;
        crate::agent::store::write_json(&self.config.join(name), value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider(name: &str, protocol: Protocol, thinking: ThinkingStyle) -> ProviderConfig {
        ProviderConfig {
            name: name.into(),
            protocol,
            base_url: "https://api.example.com".into(),
            api_key: "k".into(),
            models: vec![ModelSpec {
                name: "m".into(),
                vision: false,
                thinking,
                thinking_enabled: DEFAULT_THINKING_ENABLED,
                context_window: 1000,
                max_output: 100,
            }],
        }
    }

    #[test]
    fn settings_and_providers_round_trip_with_defaults() {
        let base = std::env::temp_dir().join(format!(
            "harnessgeek-config-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let store = ConfigStore::new(&base);
        assert_eq!(store.settings().unwrap(), Settings::default());
        std::fs::create_dir_all(base.join("config")).unwrap();
        std::fs::write(
            base.join("config/settings.json"),
            br#"{"keep_tool_results": 5}"#,
        )
        .unwrap();
        let settings = store.settings().unwrap();
        assert_eq!(settings.keep_tool_results, 5);
        assert_eq!(settings.foreground_wait_seconds, 120);
        let providers = Providers(vec![provider(
            "ds",
            Protocol::Openai,
            ThinkingStyle::ThinkingType,
        )]);
        store.save_providers(&providers).unwrap();
        assert_eq!(store.providers().unwrap(), providers);
        assert_eq!(providers.first().as_deref(), Some("ds/m"));
        assert!(providers.resolve("ds/m").is_some() && providers.resolve("ds/x").is_none());

        // Legacy providers.json without `thinking_enabled` defaults to `DEFAULT_THINKING_ENABLED`.
        std::fs::write(
            base.join("config/providers.json"),
            br#"[{"name":"ds","protocol":"openai","base_url":"https://api.example.com","api_key":"k","models":[{"name":"m","vision":false,"thinking":"thinking_type","context_window":1000,"max_output":100}]}]"#,
        )
        .unwrap();
        let legacy = store.providers().unwrap();
        assert_eq!(legacy.0[0].models[0].thinking_enabled, DEFAULT_THINKING_ENABLED);

        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn incomplete_models_can_be_saved_but_cannot_be_resolved() {
        let mut config = provider("p", Protocol::Openai, ThinkingStyle::None);
        let mut pending = config.models[0].clone();
        pending.name = "pending".into();
        pending.max_output = 0;
        config.models.insert(0, pending);
        let mut providers = Providers(vec![config]);
        assert!(providers.validate().is_ok());
        assert!(providers.resolve("p/pending").is_none());
        assert_eq!(providers.first().as_deref(), Some("p/m"));
        providers.0[0].models.remove(1);
        assert!(providers.first().is_none());
    }

    #[test]
    fn invalid_providers_are_refused() {
        for providers in [
            vec![provider("a/b", Protocol::Openai, ThinkingStyle::None)],
            vec![provider("a", Protocol::Openai, ThinkingStyle::Adaptive)],
            vec![
                provider("a", Protocol::Anthropic, ThinkingStyle::None),
                provider("a", Protocol::Openai, ThinkingStyle::None),
            ],
        ] {
            assert!(Providers(providers).validate().is_err());
        }
    }
}
