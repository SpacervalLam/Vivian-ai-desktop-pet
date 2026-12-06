//! 情感分析模块
//!
//! 包含子模块：
//! - `mapper`：14 类 LLM 情绪 <-> 7 类 EmotionLabel 映射
//! - `llm_classifier`：LLM 驱动的 14 类情绪分类器
//! - `response_strategy`：6 类响应策略
//! - `bridge`：EmotionBridge 情感桥接器，组合即时分类器 + LLM + PsychologyManager + 表情
//!
//! 14 类 LLM 情绪标签：
//! `happy / excited / grateful / sad / frustrated / anxious / tired /
//!  angry / disappointed / surprised / curious / neutral / bored / confused`
//!
//! EmotionLabel（7 项）是系统唯一情绪枚举，定义在 `crate::psychology` 中。

pub mod bridge;
pub mod corpus_cache;
pub mod embedding_classifier;
pub mod embedding_corpus_en;
pub mod embedding_corpus_ja;
pub mod fast_semantic;
pub mod llm_classifier;
pub mod mapper;
pub mod pattern_library;
pub mod response_strategy;

use serde::{Deserialize, Serialize};

// ============== 关键类型重导出 ==============

pub use bridge::{EmotionBridge, EmotionPipelineResult, ExpressionTrigger};
pub use embedding_classifier::EmbeddingEmotionClassifier;
pub use fast_semantic::{
    DimensionResult, EpistemicAssessment, FastPerceptionResult, FastSemanticAnalyzer,
    KnowledgeDecision, KnowledgeStatus, ScheduleAssessment,
};
pub use llm_classifier::{EmotionLlmClient, LlmEmotionClassifier};
pub use mapper::{
    emotion_label_to_llm, is_valid_llm_emotion, llm_emotion_valence_arousal, llm_to_emotion_label,
    normalize_llm_emotion, LlmEmotion, LLM_EMOTION_LABELS,
};
pub use response_strategy::{
    ResponseStrategy, ResponseStrategyRecommendation, ResponseStrategyType,
};

// ============== EmotionResult ==============

/// 单次情感分析结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmotionResult {
    pub emotion: String,
    pub intensity: f64,
    pub valence: f64,
    pub arousal: f64,
    /// 结果来源：`keyword` / `llm` / `llm_fallback` / `llm_parse_fail` / `no_llm` / `embedding_*` 等
    #[serde(default = "default_source")]
    pub source: String,
    /// 分类置信度 [0.0, 1.0]，仅嵌入分类器填充
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    /// 次高票情绪标签（当与主情绪差距较小时填充）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secondary_emotion: Option<String>,
    /// 情绪指向：`self` / `other` / `ai` / `situation`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

/// `EmotionResult.source` 的兜底取值：没有经过任何分类器、直接给出 neutral 时使用。
const SOURCE_FALLBACK: &str = "fallback";

fn default_source() -> String {
    SOURCE_FALLBACK.to_string()
}

impl Default for EmotionResult {
    fn default() -> Self {
        Self {
            emotion: "neutral".to_string(),
            intensity: 0.0,
            valence: 0.0,
            arousal: 0.0,
            source: SOURCE_FALLBACK.to_string(),
            confidence: None,
            secondary_emotion: None,
            target: None,
        }
    }
}

impl EmotionResult {
    /// 构造一个 neutral 的默认结果（source = [`SOURCE_FALLBACK`]）
    pub fn neutral() -> Self {
        Self::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_emotion_result_default_has_source() {
        let r = EmotionResult::default();
        assert_eq!(r.source, SOURCE_FALLBACK);
        assert_eq!(r.emotion, "neutral");
    }

    #[test]
    fn test_emotion_result_serde_with_source() {
        let r = EmotionResult {
            emotion: "happy".to_string(),
            intensity: 0.8,
            valence: 0.7,
            arousal: 0.5,
            source: "llm".to_string(),
            ..Default::default()
        };
        let json = serde_json::to_string(&r).unwrap();
        assert!(json.contains("\"source\":\"llm\""));
        // 反序列化
        let parsed: EmotionResult = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.source, "llm");
    }

    #[test]
    fn test_emotion_result_serde_backwards_compatible() {
        // 不含 source 字段的 JSON 应能反序列化（回落到默认来源）
        let legacy_json = r#"{"emotion":"neutral","intensity":0.0,"valence":0.0,"arousal":0.0}"#;
        let parsed: EmotionResult = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(parsed.emotion, "neutral");
        assert_eq!(parsed.source, SOURCE_FALLBACK); // 默认值
    }
}
