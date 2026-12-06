//! 根据用户情绪与角色当前情绪推荐响应策略。

use serde::{Deserialize, Serialize};

use crate::psychology::EmotionLabel;
use super::EmotionResult;

/// 响应策略类型（6 类）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ResponseStrategyType {
    /// 安慰 — 用于 sad/anxious/disappointed 等负面低唤醒情绪
    Comfort,
    /// 鼓励 — 用于 tired 等需要正向激励的情绪
    Encourage,
    /// 庆祝 — 用于 happy/excited 等积极高唤醒情绪
    Celebrate,
    /// 共情 — 用于 angry/frustrated 等需要先理解再回应的情绪
    Empathize,
    /// 转移话题 — 用于 bored 等需要换轨的情绪
    Redirect,
    /// 倾听 — 默认策略，用于 neutral/curious/grateful 等中性情绪
    #[default]
    Listen,
}

impl ResponseStrategyType {
    /// 字符串标签
    pub fn as_str(&self) -> &'static str {
        match self {
            ResponseStrategyType::Comfort => "comfort",
            ResponseStrategyType::Encourage => "encourage",
            ResponseStrategyType::Celebrate => "celebrate",
            ResponseStrategyType::Empathize => "empathize",
            ResponseStrategyType::Redirect => "redirect",
            ResponseStrategyType::Listen => "listen",
        }
    }

    /// 策略对应的 prompt 提示词片段
    pub fn prompt_fragment(&self) -> &'static str {
        match self {
            ResponseStrategyType::Comfort => {
                "The user appears to be sad, anxious, or disappointed. Respond with comfort and warmth. \
                 Acknowledge their feelings first, then offer gentle reassurance. \
                 Do not minimize their emotions or rush to give solutions. \
                 Keep tone soft, supportive, and unhurried."
            }
            ResponseStrategyType::Encourage => {
                "The user seems tired or low on energy. Respond with encouragement. \
                 Recognize their effort, offer small actionable suggestions, \
                 and use a warm but not overly enthusiastic tone. \
                 Avoid toxic positivity — validate the difficulty first."
            }
            ResponseStrategyType::Celebrate => {
                "The user is happy or excited. Match their energy and celebrate with them! \
                 Use exclamation where appropriate, mirror their enthusiasm, \
                 and ask follow-up questions that let them share more of the good news."
            }
            ResponseStrategyType::Empathize => {
                "The user is angry or frustrated. First empathize without arguing or defending. \
                 Acknowledge their perspective ('That does sound frustrating...'). \
                 Do not contradict or correct them in this turn. \
                 Stay calm, neutral, and on their side."
            }
            ResponseStrategyType::Redirect => {
                "The user seems bored or stuck. Gently redirect the conversation \
                 to a fresh topic or a lighter angle. Offer a small interesting tidbit \
                 or ask an open-ended question to re-engage them."
            }
            ResponseStrategyType::Listen => {
                "The user is calm, curious, grateful, or neutral. Practice active listening. \
                 Ask clarifying questions, reflect back what they say, \
                 and let them lead the direction of the conversation."
            }
        }
    }
}

fn base_strategy_for_user_emotion(emotion: &str) -> ResponseStrategyType {
    match emotion {
        "happy" | "excited" => ResponseStrategyType::Celebrate,
        "sad" | "disappointed" | "anxious" => ResponseStrategyType::Comfort,
        "angry" | "frustrated" => ResponseStrategyType::Empathize,
        "tired" => ResponseStrategyType::Encourage,
        "bored" => ResponseStrategyType::Redirect,
        _ => ResponseStrategyType::Listen,
    }
}

fn adjust_strategy_for_pet(
    base: ResponseStrategyType,
    user_emotion: &str,
    pet_emotion: EmotionLabel,
) -> ResponseStrategyType {
    match (user_emotion, pet_emotion) {
        ("angry" | "frustrated", EmotionLabel::Anger) => ResponseStrategyType::Comfort,
        ("anxious", EmotionLabel::Fear) => ResponseStrategyType::Comfort,
        ("sad" | "disappointed", EmotionLabel::Joy) => ResponseStrategyType::Comfort,
        ("excited" | "happy", EmotionLabel::Joy) => ResponseStrategyType::Celebrate,
        ("bored", EmotionLabel::Loneliness) => ResponseStrategyType::Redirect,
        _ => base,
    }
}

/// 响应策略推荐结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResponseStrategyRecommendation {
    pub strategy: ResponseStrategyType,
    pub user_emotion: String,
    pub pet_emotion: String,
    pub prompt_fragment: String,
    /// 是否因宠物情绪而调整过基础策略
    pub adjusted_by_pet: bool,
}

/// 响应策略选择器
pub struct ResponseStrategy;

impl ResponseStrategy {
    /// 综合用户情绪与宠物情绪推荐响应策略（含是否调整标记）
    pub fn recommend_detailed(
        user_emotion: &EmotionResult,
        pet_emotion: &EmotionLabel,
    ) -> ResponseStrategyRecommendation {
        let normalized = super::mapper::normalize_llm_emotion(&user_emotion.emotion);
        let base = base_strategy_for_user_emotion(normalized);
        let final_strategy = adjust_strategy_for_pet(base, normalized, *pet_emotion);
        ResponseStrategyRecommendation {
            strategy: final_strategy,
            user_emotion: normalized.to_string(),
            pet_emotion: pet_emotion.as_str().to_string(),
            prompt_fragment: final_strategy.prompt_fragment().to_string(),
            adjusted_by_pet: base != final_strategy,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_result(emotion: &str, intensity: f64) -> EmotionResult {
        EmotionResult {
            emotion: emotion.to_string(),
            intensity,
            valence: 0.0,
            arousal: 0.0,
            source: "test".to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn test_recommend_detailed_maps_emotions_and_pet_adjustments() {
        let cases = [
            ("happy", EmotionLabel::Curiosity, ResponseStrategyType::Celebrate, false),
            ("excited", EmotionLabel::Joy, ResponseStrategyType::Celebrate, false),
            ("sad", EmotionLabel::Joy, ResponseStrategyType::Comfort, false),
            ("anxious", EmotionLabel::Fear, ResponseStrategyType::Comfort, false),
            ("tired", EmotionLabel::Curiosity, ResponseStrategyType::Encourage, false),
            ("bored", EmotionLabel::Loneliness, ResponseStrategyType::Redirect, false),
            ("angry", EmotionLabel::Curiosity, ResponseStrategyType::Empathize, false),
            ("angry", EmotionLabel::Anger, ResponseStrategyType::Comfort, true),
            ("frustrated", EmotionLabel::Anger, ResponseStrategyType::Comfort, true),
            ("neutral", EmotionLabel::Curiosity, ResponseStrategyType::Listen, false),
        ];
        for (emo, pet, expected, adjusted) in cases {
            let rec = ResponseStrategy::recommend_detailed(&make_result(emo, 0.7), &pet);
            assert_eq!(rec.strategy, expected, "emotion={emo} pet={pet:?}");
            assert_eq!(rec.adjusted_by_pet, adjusted, "emotion={emo} pet={pet:?}");
            assert!(!rec.prompt_fragment.is_empty());
        }
    }
}
