//! The model list is data: a built-in catalog today, the same JSON from a database later.
//! Credentials and endpoint addresses belong to the owner, never to downloaded catalog entries.
use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::time::Duration;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Family {
    Open,
    Premium,
    /// Added by the person on one of their services.
    Custom,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    Included,
    LowCost,
    Premium,
    /// Billed by the person's own service, at whatever it charges.
    OwnKey,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Anthropic,
    ChatGpt,
    Compatible,
    /// The person's Claude plan, through their own Claude Code.
    ClaudeCode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub maker: String,
    pub family: Family,
    pub tier: Tier,
    pub provider: Provider,
    pub provider_model: String,
    pub endpoint: Option<String>,
    pub context_window: usize,
    pub strengths: String,
    pub tools: bool,
}

pub trait Catalog {
    fn models(&self) -> impl Future<Output = Vec<ModelInfo>> + Send;
}

pub struct MockCatalog;
impl Catalog for MockCatalog {
    async fn models(&self) -> Vec<ModelInfo> {
        built_in()
    }
}

/// A URL returning a JSON array of `ModelInfo`. Disabled unless the owner sets `ai.catalog_url`.
/// Invalid, unavailable or empty catalogs fall back as a whole, so there is always a usable list.
pub struct RemoteCatalog {
    pub url: String,
}
impl Catalog for RemoteCatalog {
    async fn models(&self) -> Vec<ModelInfo> {
        async {
            validate_url(&self.url).ok()?;
            let response = client().get(&self.url).send().await.ok()?.error_for_status().ok()?;
            let models: Vec<ModelInfo> = response.json().await.ok()?;
            valid_models(&models).then_some(models)
        }
        .await
        .unwrap_or_else(built_in)
    }
}

pub async fn models(url: Option<&str>) -> Vec<ModelInfo> {
    match url.filter(|u| !u.trim().is_empty()) {
        Some(url) => RemoteCatalog { url: url.into() }.models().await,
        None => MockCatalog.models().await,
    }
}

fn valid_models(models: &[ModelInfo]) -> bool {
    let mut ids = HashSet::new();
    !models.is_empty()
        && models.iter().all(|m| {
            !m.id.is_empty()
                && !m.name.is_empty()
                && !m.provider_model.is_empty()
                && (1..=100_000_000).contains(&m.context_window)
                && ids.insert(&m.id)
                && (m.provider != Provider::Compatible || m.endpoint.as_deref().is_some_and(valid_endpoint))
        })
}

pub const ENDPOINTS: &[(&str, &str)] = &[
    ("openrouter", "https://openrouter.ai/api/v1"),
    ("openai", "https://api.openai.com/v1"),
    ("groq", "https://api.groq.com/openai/v1"),
    ("gemini", "https://generativelanguage.googleapis.com/v1beta/openai"),
    ("lmstudio", "http://127.0.0.1:1234/v1"),
    ("ollama", "http://127.0.0.1:11434/v1"),
];

/// The built-in services that run on this computer. They need no key: a model on one is ready
/// when the service is running and has that model.
pub const ON_THIS_COMPUTER: &[&str] = &["lmstudio", "ollama"];

pub fn valid_endpoint(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

pub fn endpoint_url(name: &str, overrides: &BTreeMap<String, String>) -> Option<String> {
    overrides.get(name).cloned().or_else(|| ENDPOINTS.iter().find(|(n, _)| *n == name).map(|(_, u)| (*u).into()))
}

/// Plain HTTP is useful for a local service; remote services must use HTTPS. No secrets in URLs.
pub fn validate_url(url: &str) -> Result<(), &'static str> {
    let url = reqwest::Url::parse(url).map_err(|_| "Enter a full service address.")?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if url.host_str().is_none()
        || !(url.scheme() == "https" || (url.scheme() == "http" && local))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("Use an https address (or http on this computer), without a key, query or fragment.");
    }
    Ok(())
}

/// Whether `url` is on this computer, where a service needs no key.
pub fn is_local(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|url| matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_default()
}

/// Installed model ids, or None when the local service cannot be reached.
pub async fn local_models(base_url: &str) -> Option<Vec<String>> {
    validate_url(base_url).ok()?;
    let response = client()
        .get(format!("{}/models", base_url.trim_end_matches('/')))
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    let body: serde_json::Value = response.json().await.ok()?;
    Some(body["data"].as_array()?.iter().filter_map(|m| m["id"].as_str().map(str::to_owned)).collect())
}

/// What's assumed a model can read at once when its service doesn't say.
pub const UNKNOWN_WINDOW: usize = 32_000;
/// The longest model id kept.
const MAX_MODEL_ID: usize = 200;

/// Whether `model` can be a model id on a service: one word, as services write them
/// (`anthropic/claude-opus-5.5`, `gpt-6.1-sol`, `qwen3:8b`, `~openai/gpt-sol-latest`).
pub fn valid_model_id(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= MAX_MODEL_ID
        && model
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.' | ':' | '@' | '+' | '~'))
}

/// A model the person added on one of their services.
pub fn custom_model(
    endpoint: &str,
    model: &str,
    name: Option<&str>,
    context_window: Option<usize>,
    tools: bool,
) -> ModelInfo {
    // Routers name models `maker/model`.
    let maker = model.split_once('/').map_or(endpoint, |(maker, _)| maker);
    ModelInfo {
        id: format!("{endpoint}:{model}"),
        name: name.map(str::trim).filter(|n| !n.is_empty()).unwrap_or(model).into(),
        maker: maker.into(),
        family: Family::Custom,
        tier: Tier::OwnKey,
        provider: Provider::Compatible,
        provider_model: model.into(),
        endpoint: Some(endpoint.into()),
        context_window: context_window.filter(|w| (1..=100_000_000).contains(w)).unwrap_or(UNKNOWN_WINDOW),
        strengths: if tools { "Added by you" } else { "Added by you · no drive search" }.into(),
        tools,
    }
}

/// A model as its service lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ServiceModel {
    pub id: String,
    pub name: String,
    /// Tokens it reads at once, when the service says.
    pub context_window: Option<usize>,
    /// Whether it can call tools, when the service says.
    pub tools: Option<bool>,
}

/// Every model a service offers this key, as the service orders them. `key` may be empty for a
/// service that lists its models to anyone (OpenRouter, a local Ollama).
pub async fn service_models(base_url: &str, key: &str) -> Result<Vec<ServiceModel>, String> {
    validate_url(base_url)?;
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())?;
    let mut request = http.get(format!("{}/models", base_url.trim_end_matches('/')));
    if !key.is_empty() {
        request = request.bearer_auth(key);
    }
    let response = request.send().await.map_err(|_| "Couldn't reach this service. Check its address.".to_owned())?;
    match response.status().as_u16() {
        200..=299 => {}
        401 | 403 => return Err("This service didn't accept the key.".into()),
        404 => return Err("This service doesn't list its models. Type the model's id instead.".into()),
        code => return Err(format!("This service answered with an error ({code}).")),
    }
    let body: serde_json::Value =
        response.json().await.map_err(|_| "This service's model list couldn't be read.".to_owned())?;
    Ok(parse_service_models(&body))
}

/// Reads OpenAI's list shape (`data: [{id}]`), with what OpenRouter, Groq and others add to it.
fn parse_service_models(body: &serde_json::Value) -> Vec<ServiceModel> {
    let list = body.get("data").or_else(|| body.get("models")).and_then(|l| l.as_array()).cloned().unwrap_or_default();
    let mut seen = HashSet::new();
    list.iter()
        .filter_map(|m| {
            let id = m.get("id").and_then(|v| v.as_str()).filter(|id| valid_model_id(id))?.to_owned();
            if !seen.insert(id.clone()) {
                return None;
            }
            let name = ["name", "display_name"].iter().find_map(|k| m.get(*k)?.as_str()).unwrap_or(&id).to_owned();
            let context_window = ["context_length", "context_window"]
                .iter()
                .find_map(|k| m.get(*k)?.as_u64())
                .or_else(|| m.pointer("/top_provider/context_length")?.as_u64())
                .map(|n| n as usize)
                .filter(|n| *n > 0);
            let tools = m
                .get("supported_parameters")
                .and_then(|p| p.as_array())
                .map(|p| p.iter().any(|v| v.as_str() == Some("tools")));
            Some(ServiceModel { id, name, context_window, tools })
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Readiness {
    #[serde(rename = "ready")]
    Ready,
    #[serde(rename = "needs key")]
    NeedsKey,
    #[serde(rename = "needs sign-in")]
    NeedsSignIn,
    #[serde(rename = "not running")]
    NotRunning,
    #[serde(rename = "set up")]
    SetUp,
}

/// `claude_code`: whether Claude Code is signed in on this computer, or `None` when it isn't installed.
pub fn readiness(
    model: &ModelInfo,
    has_key: bool,
    has_plan: bool,
    local: Option<&[String]>,
    claude_code: Option<bool>,
) -> Readiness {
    match model.provider {
        Provider::ClaudeCode => match claude_code {
            Some(true) => Readiness::Ready,
            Some(false) => Readiness::NeedsSignIn,
            None => Readiness::SetUp,
        },
        Provider::ChatGpt => {
            if has_plan {
                Readiness::Ready
            } else {
                Readiness::NeedsSignIn
            }
        }
        Provider::Compatible if model.endpoint.as_deref().is_some_and(|e| ON_THIS_COMPUTER.contains(&e)) => match local
        {
            None => Readiness::NotRunning,
            Some(ids) if ids.iter().any(|id| id == &model.provider_model) => Readiness::Ready,
            Some(_) => Readiness::SetUp,
        },
        _ => {
            if has_key {
                Readiness::Ready
            } else {
                Readiness::NeedsKey
            }
        }
    }
}

pub fn chatgpt_model(id: String, name: String) -> ModelInfo {
    ModelInfo {
        provider_model: id.clone(),
        id,
        name,
        maker: "OpenAI".into(),
        family: Family::Premium,
        tier: Tier::Included,
        provider: Provider::ChatGpt,
        endpoint: None,
        context_window: 200_000,
        strengths: "General answers · your ChatGPT plan".into(),
        tools: true,
    }
}

/// The catalog id of a model answered through Claude Code.
pub fn claude_code_id(model: &str) -> String {
    format!("claude-code:{model}")
}

fn built_in() -> Vec<ModelInfo> {
    let mut models: Vec<ModelInfo> = crate::claude_code::MODELS
        .iter()
        .map(|(model, name)| ModelInfo {
            id: claude_code_id(model),
            name: (*name).into(),
            maker: "Anthropic".into(),
            family: Family::Premium,
            tier: Tier::Included,
            provider: Provider::ClaudeCode,
            provider_model: (*model).into(),
            endpoint: None,
            context_window: 200_000,
            strengths: "Your Claude plan, through Claude Code".into(),
            tools: true,
        })
        .collect();
    models.extend(anthropic_models());
    models.extend(other_models());
    models
}

fn anthropic_models() -> Vec<ModelInfo> {
    crate::MODELS
        .iter()
        .map(|(id, name)| ModelInfo {
            id: (*id).into(),
            name: (*name).into(),
            maker: "Anthropic".into(),
            family: Family::Premium,
            tier: if id.contains("haiku") { Tier::LowCost } else { Tier::Premium },
            provider: Provider::Anthropic,
            provider_model: (*id).into(),
            endpoint: None,
            // What a conversation may grow to here, well inside these models' 1M-token windows.
            context_window: 200_000,
            strengths: if id.contains("fable") {
                "The most capable, for the hardest questions"
            } else if id.contains("opus") {
                "Careful reasoning and writing"
            } else if id.contains("sonnet") {
                "Quick and capable for everyday questions"
            } else {
                "Fastest, for simple questions"
            }
            .into(),
            tools: true,
        })
        .collect()
}

fn other_models() -> Vec<ModelInfo> {
    let mut models = Vec::new();
    for (endpoint, model, name, maker, family, window, tools, strengths) in [
        (
            "gemini",
            "gemini-2.5-flash",
            "Gemini 2.5 Flash",
            "Google",
            Family::Premium,
            1_048_576,
            true,
            "Fast answers over long documents",
        ),
        (
            "openrouter",
            "qwen/qwen3-32b",
            "Qwen3 32B",
            "Alibaba",
            Family::Open,
            40_960,
            true,
            "Everyday answers and reasoning",
        ),
        (
            "openrouter",
            "meta-llama/llama-3.3-70b-instruct",
            "Llama 3.3 70B",
            "Meta",
            Family::Open,
            131_072,
            true,
            "Balanced general answers",
        ),
        (
            "openrouter",
            "mistralai/mistral-small-3.2-24b-instruct",
            "Mistral Small 3.2",
            "Mistral AI",
            Family::Open,
            128_000,
            true,
            "Strong at documents",
        ),
        (
            "openrouter",
            "google/gemma-3-27b-it",
            "Gemma 3 27B",
            "Google",
            Family::Open,
            131_072,
            false,
            "Writing and general answers · no drive search",
        ),
        (
            "groq",
            "llama-3.3-70b-versatile",
            "Llama 3.3 70B",
            "Meta",
            Family::Open,
            131_072,
            true,
            "Fast general answers",
        ),
        // Conservative local windows: Ollama's configured context can be smaller than the model's maximum.
        ("ollama", "qwen3:8b", "Qwen3 8B", "Alibaba", Family::Open, 4096, true, "Everyday answers on this computer"),
        ("ollama", "llama3.1:8b", "Llama 3.1 8B", "Meta", Family::Open, 4096, true, "General answers on this computer"),
        (
            "ollama",
            "mistral:7b",
            "Mistral 7B",
            "Mistral AI",
            Family::Open,
            4096,
            true,
            "Compact document assistant on this computer",
        ),
        (
            "ollama",
            "gemma3:4b",
            "Gemma 3 4B",
            "Google",
            Family::Open,
            4096,
            false,
            "Quick writing on this computer · no drive search",
        ),
    ] {
        models.push(ModelInfo {
            id: format!("{endpoint}:{model}"),
            name: name.into(),
            maker: maker.into(),
            family,
            tier: if endpoint == "ollama" { Tier::Included } else { Tier::LowCost },
            provider: Provider::Compatible,
            provider_model: model.into(),
            endpoint: Some(endpoint.into()),
            context_window: window,
            strengths: strengths.into(),
            tools,
        });
    }
    models
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn the_mock_lists_unique_models_and_readiness_tracks_setup() {
        let models = MockCatalog.models().await;
        assert!(valid_models(&models));
        assert_eq!(models.len(), 14 + crate::claude_code::MODELS.len());
        for model in &models {
            assert_eq!(
                readiness(model, false, false, None, None),
                if model.provider == Provider::ClaudeCode {
                    Readiness::SetUp
                } else if model.endpoint.as_deref() == Some("ollama") {
                    Readiness::NotRunning
                } else {
                    Readiness::NeedsKey
                }
            );
            assert_eq!(
                readiness(model, true, false, Some(std::slice::from_ref(&model.provider_model)), Some(true)),
                Readiness::Ready
            );
        }
        // A Claude plan answers once Claude Code is signed in: no key or ChatGPT plan stands in for it.
        let plan = models.iter().find(|m| m.provider == Provider::ClaudeCode).expect("a Claude Code model");
        assert_eq!(plan.id, "claude-code:default");
        assert_eq!(readiness(plan, true, true, None, Some(false)), Readiness::NeedsSignIn);
        assert_eq!(readiness(plan, true, true, None, None), Readiness::SetUp);
        let local = models.iter().find(|m| m.endpoint.as_deref() == Some("ollama")).expect("a local model");
        assert_eq!(readiness(local, false, false, Some(&[]), None), Readiness::SetUp);
        let plan = chatgpt_model("plan-model".into(), "Plan model".into());
        assert_eq!(readiness(&plan, true, false, None, None), Readiness::NeedsSignIn);
        assert_eq!(readiness(&plan, false, true, None, None), Readiness::Ready);
    }
    #[test]
    fn a_service_list_is_read_whatever_extras_the_service_adds() {
        let body = serde_json::json!({ "data": [
            { "id": "anthropic/claude-opus-5.5", "name": "Claude Opus 5.5", "context_length": 1_000_000,
              "supported_parameters": ["tools", "max_tokens"] },
            { "id": "google/gemma-3-27b-it", "top_provider": { "context_length": 131_072 }, "supported_parameters": [] },
            { "id": "llama-3.3-70b-versatile", "context_window": 131_072 },
            { "id": "gpt-6.1-sol" },
            { "id": "gpt-6.1-sol" },
            { "id": "~openai/gpt-sol-latest", "name": "OpenAI: GPT Sol (latest)" },
            { "id": "not a model id" },
            { "name": "no id" },
        ] });
        let models = parse_service_models(&body);
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            [
                "anthropic/claude-opus-5.5",
                "google/gemma-3-27b-it",
                "llama-3.3-70b-versatile",
                "gpt-6.1-sol",
                "~openai/gpt-sol-latest"
            ]
        );
        assert_eq!(
            (models[0].name.as_str(), models[0].context_window, models[0].tools),
            ("Claude Opus 5.5", Some(1_000_000), Some(true))
        );
        assert_eq!((models[1].context_window, models[1].tools), (Some(131_072), Some(false)));
        assert_eq!((models[2].context_window, models[2].tools), (Some(131_072), None));
        assert_eq!((models[3].name.as_str(), models[3].context_window), ("gpt-6.1-sol", None));
        assert!(parse_service_models(&serde_json::json!({ "error": "no" })).is_empty());
    }

    #[test]
    fn a_model_the_person_adds_answers_through_its_service() {
        let model =
            custom_model("openrouter", "anthropic/claude-opus-5.5", Some(" Claude Opus 5.5 "), Some(1_000_000), true);
        assert_eq!(model.id, "openrouter:anthropic/claude-opus-5.5");
        assert_eq!((model.name.as_str(), model.maker.as_str()), ("Claude Opus 5.5", "anthropic"));
        assert_eq!((model.provider, model.endpoint.as_deref()), (Provider::Compatible, Some("openrouter")));
        assert!(valid_models(std::slice::from_ref(&model)));
        assert_eq!(readiness(&model, false, false, None, None), Readiness::NeedsKey);
        assert_eq!(readiness(&model, true, false, None, None), Readiness::Ready);
        // On LM Studio or Ollama no key counts: the service has to be running, with the model in it.
        let here = custom_model("lmstudio", "qwen3-8b-mlx", None, None, true);
        assert_eq!(readiness(&here, true, false, None, None), Readiness::NotRunning);
        assert_eq!(readiness(&here, false, false, Some(&["other".to_owned()]), None), Readiness::SetUp);
        assert_eq!(readiness(&here, false, false, Some(&["qwen3-8b-mlx".to_owned()]), None), Readiness::Ready);
        assert!(ON_THIS_COMPUTER.iter().all(|name| endpoint_url(name, &BTreeMap::new()).is_some_and(|u| is_local(&u))));
        let plain = custom_model("my-server", "qwen3:8b", None, None, false);
        assert_eq!(
            (plain.name.as_str(), plain.maker.as_str(), plain.context_window),
            ("qwen3:8b", "my-server", UNKNOWN_WINDOW)
        );
        assert!(!plain.tools && plain.strengths.contains("no drive search"));
        for bad in ["", "two words", "new\nline", "quote\"", &"x".repeat(201)] {
            assert!(!valid_model_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn service_addresses_do_not_contain_credentials() {
        for bad in ["file:///tmp/key", "https://user:secret@host/v1", "http://remote/v1", "https://host/v1?key=secret"]
        {
            assert!(validate_url(bad).is_err());
        }
        assert!(validate_url("http://127.0.0.1:11434/v1").is_ok());
        assert!(is_local("http://127.0.0.1:1234/v1") && is_local("http://localhost:11434/v1"));
        assert!(!is_local("https://openrouter.ai/api/v1") && !is_local("not an address"));
        assert!(!valid_endpoint("../key"));
    }
}
