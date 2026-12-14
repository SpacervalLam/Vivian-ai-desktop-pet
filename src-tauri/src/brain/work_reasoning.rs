//! 会话推理档位 —— 档位标识，以及模型能力到前端滑轨停点的映射。
//!
//! 档位是**按模型**变化的：能力表里有的模型 3 档、有的 5 档，有的只有开关，
//! 有的固定开启（思考常开），有的完全由服务端决定。前端只按 `Options::levels`
//! 渲染停点，不再假设档位数量。
//!
//! 关键不变量：
//! - `Off`（关闭推理）与 `Effort(Low)`（真正的低档）是两个值、两个 id（`off` / `low`）。
//!   旧存档把关闭存成 `low`，读盘时由 `coding_agent::normalize_session` 迁移一次
//!   （见 `CodingSession::reasoning_level_version`），迁移后 `low` 只表示低档。
//! - `levels` 为空表示推理强度由服务端决定，只展示「自动」。
use serde::Serialize;

use crate::config::manager::TaskRouteConfig;
use crate::providers::reasoning::{ReasoningControl, ReasoningEffort, ReasoningMode, ReasoningPreference};
use crate::providers::{reasoning, reasoning_profiles, request_body};

/// 档位的完整顺序（能力表里支持的子集按此顺序成为滑轨停点）。
const EFFORTS: [ReasoningEffort; 6] = [
    ReasoningEffort::Minimal, ReasoningEffort::Low, ReasoningEffort::Medium,
    ReasoningEffort::High, ReasoningEffort::Xhigh, ReasoningEffort::Max,
];

/// 会话保存的推理档位。
///
/// `Auto` 交给服务端默认；`Off` 关闭推理；`On` 开启但不带档位；`Effort` 是具体档位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReasoningLevel {
    Auto,
    Off,
    On,
    Effort(ReasoningEffort),
}

impl ReasoningLevel {
    /// 持久化 / 前后端共享的标识。
    pub(crate) fn id(self) -> &'static str {
        match self {
            ReasoningLevel::Auto => "auto",
            ReasoningLevel::Off => "off",
            ReasoningLevel::On => "on",
            ReasoningLevel::Effort(effort) => effort.as_str(),
        }
    }

    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw {
            "auto" => Some(ReasoningLevel::Auto),
            "off" => Some(ReasoningLevel::Off),
            "on" => Some(ReasoningLevel::On),
            other => EFFORTS
                .iter()
                .copied()
                .find(|effort| effort.as_str() == other)
                .map(ReasoningLevel::Effort),
        }
    }

    pub(crate) fn preference(self) -> ReasoningPreference {
        match self {
            ReasoningLevel::Auto => ReasoningPreference::AUTO,
            ReasoningLevel::Off => ReasoningPreference {
                mode: ReasoningMode::Off,
                effort: None,
                budget_tokens: None,
            },
            ReasoningLevel::On => ReasoningPreference::on(None),
            ReasoningLevel::Effort(effort) => ReasoningPreference::on(Some(effort)),
        }
    }
}

/// 会话档位 → 请求偏好。无法识别的档位按 `Auto` 处理（不干预服务端默认）。
pub(crate) fn preference(level: &str) -> ReasoningPreference {
    ReasoningLevel::parse(level)
        .map(ReasoningLevel::preference)
        .unwrap_or(ReasoningPreference::AUTO)
}

/// 一个工作模型可选的推理档位，同时是前端滑轨的数据源。
#[derive(Default, Serialize)]
pub(crate) struct Options {
    /// 有序停点。空表示推理强度由服务端决定，只展示「自动」。
    levels: Vec<&'static str>,
    /// 处在「自动」时滑轨的视觉落点（模型默认档），可能不在 `levels` 里。
    #[serde(skip_serializing_if = "Option::is_none")]
    default_level: Option<&'static str>,
}

impl Options {
    pub(crate) fn for_route(route: &TaskRouteConfig) -> Self {
        let profile = crate::providers::preset_adapter::profile_for(
            &crate::plugins::load_provider_presets(), &route.provider_type, &route.endpoint, &route.model,
        );
        Self::from_profile(route, profile.as_ref())
    }

    pub(crate) fn from_profile(route: &TaskRouteConfig, profile: Option<&reasoning_profiles::ReasoningProfile>) -> Self {
        if route.reasoning_overrides.as_ref().is_some_and(request_body::is_full) {
            return Self::default();
        }
        let capability = reasoning::resolve_reasoning_capability(&route.model);
        let levels = if let Some(profile) = profile {
            profile_levels(profile)
        } else if let Some(efforts) = reasoning_profiles::gemini_efforts(&route.provider_type, &route.model) {
            let mut levels = Vec::new();
            if reasoning_profiles::gemini_can_disable(&route.provider_type, &route.model) {
                levels.push("off");
            }
            levels.extend(efforts.iter().map(|effort| effort.as_str()));
            levels
        } else {
            capability_levels(&capability)
        };
        let default_level = route.reasoning.and_then(|pref| match pref.mode {
            ReasoningMode::Off => Some("off"),
            ReasoningMode::On => Some(pref.effort.map_or("on", |effort| effort.as_str())),
            ReasoningMode::Auto => None,
        }).or_else(|| capability.auto_effort.or(capability.default_effort).map(|effort| effort.as_str()))
          .filter(|level| levels.contains(level));
        Self { levels, default_level }
    }

    pub(crate) fn supports(&self, level: ReasoningLevel) -> bool {
        matches!(level, ReasoningLevel::Auto) || self.levels.contains(&level.id())
    }

    /// 旧档位在新模型上仍可用就保留，否则回到新模型的默认行为。
    ///
    /// 默认行为就是「自动」（服务端默认）；只有单一停点的模型没有自动可选
    /// （思考常开），落到那个停点。
    pub(crate) fn keep_or_default(&self, level: &str) -> &'static str {
        match ReasoningLevel::parse(level) {
            Some(level) if self.supports(level) => level.id(),
            _ => match self.levels.as_slice() {
                [only] => *only,
                _ => ReasoningLevel::Auto.id(),
            },
        }
    }
}

fn capability_levels(capability: &reasoning::ReasoningCapability) -> Vec<&'static str> {
    let mut levels = Vec::new();
    if capability.supports_disable {
        levels.push(ReasoningLevel::Off.id());
    }
    if capability.supported_efforts.is_empty() {
        // 没有档位但可控制思考的模型（开关 / 强制开启）只有一个停点。
        if capability.control != ReasoningControl::None {
            levels.push(ReasoningLevel::On.id());
        }
    } else {
        levels.extend(capability.supported_efforts.iter().map(|effort| effort.as_str()));
    }
    levels
}

fn profile_levels(profile: &reasoning_profiles::ReasoningProfile) -> Vec<&'static str> {
    let mut levels = Vec::new();
    if profile.disabled.is_some() {
        levels.push(ReasoningLevel::Off.id());
    }
    let efforts: Vec<&'static str> = EFFORTS
        .iter()
        .filter(|effort| profile.efforts.contains_key(effort.as_str()))
        .map(|effort| effort.as_str())
        .collect();
    if efforts.is_empty() {
        if profile.disabled.is_some() {
            levels.push(ReasoningLevel::On.id());
        }
    } else {
        levels.extend(efforts);
    }
    levels
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels_of(model: &str) -> Vec<&'static str> {
        capability_levels(&reasoning::resolve_reasoning_capability(model))
    }

    #[test]
    fn stops_follow_each_models_capability() {
        // 三档 + 关闭：滑轨 4 个停点。
        assert_eq!(levels_of("o3-mini"), ["off", "low", "medium", "high"]);
        // 五档 + 关闭。
        assert_eq!(
            levels_of("gpt-5.6"),
            ["off", "low", "medium", "high", "xhigh", "max"]
        );
        // 不可关闭的三档。
        assert_eq!(levels_of("glm-5.3"), ["low", "high", "max"]);
        // 只有开关。
        assert_eq!(levels_of("glm-5"), ["off", "on"]);
        // 思考常开、无档位可调。
        assert_eq!(levels_of("kimi-k2.7-code"), ["on"]);
        // 服务端决定推理强度：没有停点，只展示「自动」。
        assert!(levels_of("some-random-model").is_empty());
    }

    #[test]
    fn gemini_stops_round_trip_through_the_protocol() {
        let mut route = TaskRouteConfig {
            provider_type: "gemini_interactions".into(),
            model: "gemini-4-neon".into(),
            reasoning: Some(preference("high")),
            ..Default::default()
        };
        let options = Options::from_profile(&route, None);
        assert_eq!(options.levels, ["low", "medium", "high", "xhigh"]);
        assert_eq!(options.default_level, Some("high"));
        for level in options.levels {
            let mut body = serde_json::json!({});
            reasoning_profiles::apply_legacy_adapter(&mut body, preference(level), &route.provider_type, &route.model);
            assert_eq!(body["generation_config"]["thinking_level"], level);
        }
        route.reasoning_overrides = Some(serde_json::json!({"$request": {}}));
        assert!(Options::from_profile(&route, None).levels.is_empty());
    }

    #[test]
    fn off_and_low_are_distinct_levels() {
        assert_eq!(ReasoningLevel::parse("off"), Some(ReasoningLevel::Off));
        assert_eq!(
            ReasoningLevel::parse("low"),
            Some(ReasoningLevel::Effort(ReasoningEffort::Low))
        );
        assert_eq!(preference("off").mode, ReasoningMode::Off);
        assert_eq!(
            preference("low"),
            ReasoningPreference::on(Some(ReasoningEffort::Low))
        );
        assert!(ReasoningLevel::parse("turbo").is_none());
    }

    #[test]
    fn keeps_supported_level_and_falls_back_to_the_new_models_default() {
        let options = Options {
            levels: vec!["off", "low", "medium", "high"],
            default_level: Some("medium"),
        };
        assert_eq!(options.keep_or_default("low"), "low");
        assert_eq!(options.keep_or_default("off"), "off");
        assert_eq!(options.keep_or_default("xhigh"), "auto");
        // 思考常开的模型没有自动可选，落到唯一停点。
        let fixed = Options { levels: vec!["on"], default_level: None };
        assert_eq!(fixed.keep_or_default("high"), "on");
    }
}
