//! Endpoint-scoped compatibility. Rules describe known capabilities only. A rule cannot
//! introduce request data, change a destination, execute code or grant a tool permission.
mod errors;
pub mod probe;
mod store;
mod wire;

use super::base::BaseProvider;
use super::capabilities::{detect_vendor, VendorId};
use once_cell::sync::Lazy;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) use errors::{can_failover, classify, Rejection};
use store::LOCAL;
pub(crate) use store::{forget, set_overrides};
pub(super) use wire::{
    apply, cache_tag, filter_declarations, probing, user_structured_output_override, Attempt,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Feature {
    Chat,
    System,
    Streaming,
    Tools,
    StreamingTools,
    ParallelTools,
    Vision,
    StructuredOutput,
    JsonMode,
    Temperature,
    MaxTokens,
    TopP,
    PresencePenalty,
    FrequencyPenalty,
    Reasoning,
    StreamOptions,
    AdditionalProperties,
    SchemaDefault,
    SchemaExamples,
    SchemaTitle,
    SchemaDialect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Support {
    Supported,
    Unsupported,
    Unknown,
}

pub type Features = BTreeMap<Feature, Support>;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Rule {
    pub id: String,
    protocol: String,
    #[serde(default)]
    vendor: Option<VendorId>,
    #[serde(default)]
    model_prefix: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    endpoint_hash: Option<String>,
    features: Features,
}

fn digest(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Target {
    protocol: String,
    model: String,
    vendor: VendorId,
    endpoint_hash: String,
    // Only this digest, timestamps and enum values reach the local history.
    key: String,
}

impl Target {
    pub(crate) fn new(protocol: &str, endpoint: &str, model: &str) -> Self {
        let protocol = protocol.trim().to_ascii_lowercase();
        let endpoint_hash = digest(endpoint.trim().trim_end_matches('/'));
        let model = model.trim();
        let key = digest(&format!("{protocol}\0{endpoint_hash}\0{model}"));
        let model = model.trim_start_matches("models/").to_ascii_lowercase();
        Self {
            protocol,
            vendor: detect_vendor(&model),
            model,
            endpoint_hash,
            key,
        }
    }

    pub(crate) fn provider(provider: &dyn BaseProvider) -> Self {
        Self::new(
            provider.compatibility_protocol(),
            provider.get_endpoint(),
            provider.get_model(),
        )
    }

    // Reopening stateful provider sessions is not a safe repair operation.
    pub(crate) fn stateless(&self) -> bool {
        !matches!(
            self.protocol.as_str(),
            "openai_agents" | "program" | "spark"
        )
    }

    pub(crate) fn profile(&self) -> Profile {
        let mut profile = Profile {
            chat_limits: matches!(self.protocol.as_str(), "chat_completions" | "zhipu"),
            ..Profile::default()
        };
        for (rule, source) in RULES.read().iter() {
            if rule.matches(self) {
                for (&feature, &support) in &rule.features {
                    profile.set(feature, support, *source);
                }
            }
        }
        LOCAL
            .read()
            .overlay(&self.key, &mut profile, chrono::Utc::now().timestamp());
        profile
    }

    pub(super) fn record(&self, features: Features, source: Source) {
        if features.is_empty() {
            return;
        }
        if let Err(error) = store::record(&self.key, features, source) {
            tracing::warn!(%error, "Unable to save model compatibility observations");
        }
    }
}

impl Rule {
    fn matches(&self, t: &Target) -> bool {
        self.protocol.eq_ignore_ascii_case(&t.protocol)
            && self.vendor.is_none_or(|v| v == t.vendor)
            && self
                .model_prefix
                .as_ref()
                .is_none_or(|v| t.model.starts_with(v))
            && self
                .model
                .as_ref()
                .is_none_or(|v| t.model.eq_ignore_ascii_case(v))
            && self
                .endpoint_hash
                .as_ref()
                .is_none_or(|v| v == &t.endpoint_hash)
    }

    fn specificity(&self) -> (bool, bool, usize, bool) {
        (
            self.endpoint_hash.is_some(),
            self.model.is_some(),
            self.model_prefix.as_ref().map_or(0, String::len),
            self.vendor.is_some(),
        )
    }
}

pub(crate) fn validate_rules(rules: &[Rule]) -> Result<(), String> {
    let mut ids = BTreeSet::new();
    let token = |s: &str| {
        (1..=96).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
    };
    if rules.len() > 512 {
        return Err("Too many compatibility rules".into());
    }
    for r in rules {
        if !token(&r.id)
            || !token(&r.protocol)
            || !ids.insert(&r.id)
            || r.features.is_empty()
            || (r.model.is_some() && r.model_prefix.is_some())
            || r.model
                .iter()
                .chain(r.model_prefix.iter())
                .any(|v| v.trim().is_empty() || v.len() > 192 || v.chars().any(char::is_control))
            || r.endpoint_hash.as_ref().is_some_and(|h| {
                h.len() != 64 || !h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            })
        {
            return Err("Invalid compatibility rule".into());
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    Builtin,
    Update,
    Learned,
    Probe,
    User,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    #[serde(skip)]
    chat_limits: bool,
    pub features: Features,
    pub sources: BTreeMap<Feature, Source>,
    pub expires_at: BTreeMap<Feature, i64>,
}

impl Profile {
    pub(super) fn set(&mut self, feature: Feature, support: Support, source: Source) {
        self.features.insert(feature, support);
        self.sources.insert(feature, source);
        self.expires_at.remove(&feature);
    }

    pub(crate) fn allows(&self, feature: Feature) -> bool {
        self.features.get(&feature) != Some(&Support::Unsupported)
    }

    pub(crate) fn explicitly_supports(&self, feature: Feature) -> bool {
        self.features.get(&feature) == Some(&Support::Supported) && self.pinned(feature)
    }

    pub(super) fn pinned(&self, feature: Feature) -> bool {
        self.sources.get(&feature) == Some(&Source::User)
    }
}

fn compile(updates: Vec<Rule>) -> Vec<(Rule, Source)> {
    let builtin: Vec<Rule> =
        serde_json::from_str(include_str!("defaults.json")).expect("built-in compatibility rules");
    validate_rules(&builtin).expect("invalid built-in compatibility rules");
    let mut rules: Vec<_> = builtin
        .into_iter()
        .map(|r| (r, Source::Builtin))
        .chain(updates.into_iter().map(|r| (r, Source::Update)))
        .collect();
    for (rule, _) in &mut rules {
        if let Some(prefix) = rule.model_prefix.as_mut() {
            prefix.make_ascii_lowercase();
        }
    }
    // Stable sort: more precise rules win, and an update wins ties.
    rules.sort_by_key(|(r, _)| r.specificity());
    rules
}

static RULES: Lazy<RwLock<Vec<(Rule, Source)>>> = Lazy::new(|| RwLock::new(compile(vec![])));

pub(crate) fn replace_updates(rules: Vec<Rule>) -> Result<(), String> {
    validate_rules(&rules)?;
    *RULES.write() = compile(rules);
    Ok(())
}

#[cfg(test)]
mod tests;
