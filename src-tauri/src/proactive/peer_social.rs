//! PeerSocialOrchestrator —— 拟人化桌宠之间交流触发与多轮微对话节拍器。
//!
//! 解决旧实现的三大失真：
//! 1. 不再以「越孤单越难过越想找室友、越开心越不想聊」的反直觉公式驱动，
//!    改由正向社交共鸣（好奇心、开心/分享欲、亲密度、共同目击事件、新鲜发现匹配度）驱动。
//! 2. 引入 6 类贴近真实同住好友的触发契机（新鲜发现分享、共同目击共鸣、室友回归/状态变化、
//!    持续思绪请教、轻松日常搭话、桌面偶遇），每类携带真实素材锚点，不空转、不硬聊。
//! 3. 引入社交电量门控、用户礼让门控（用户正在聊时不抢麦）、每对角色自适应冷却、
//!    发言均衡系数与每日上限，配合 `PeerExchangePacer` 控制自然 2–3 回合微对话收放。

use std::collections::HashMap;

use once_cell::sync::Lazy;
use parking_lot::Mutex;

use crate::mind::own_life::{FreshDiscovery, OwnLifeSnapshot};

/// 自治跨角色微对话的最大回合跳数（1 发起 + 最多 2 轮自然续接 = 3 拍）
pub const MAX_AUTONOMOUS_PEER_HOPS: u8 = 3;

/// 单角色每日自治跨角色主动发起上限（防后台持续消耗 token）
pub const DAILY_PEER_INITIATION_CAP: u32 = 12;

/// 拟人化跨角色交流触发类别
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PeerTriggerKind {
    /// 自己刚在数字生活里读到/刷到新鲜内容，想分享给合拍的室友
    DiscoveryShare,
    /// 两人共同目击了桌面/世界变化（换歌、下雨、日落、用户刚结束高强度工作离开等）
    SharedMomentResonance,
    /// 室友刚从 Busy / Rest 回到 Online，自然打个招呼问一句
    PeerStateShift,
    /// 持续个人思绪里的通用好奇（对接 ThoughtThreads）
    ThoughtThreadConsult,
    /// 熟人室友在安静或用户离场时的轻松日常搭话
    PlayfulBanterSpark,
    /// 桌面上走近偶遇
    ProximityEncounter,
}

impl PeerTriggerKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DiscoveryShare => "discovery_share",
            Self::SharedMomentResonance => "shared_moment_resonance",
            Self::PeerStateShift => "peer_state_shift",
            Self::ThoughtThreadConsult => "thought_thread_consult",
            Self::PlayfulBanterSpark => "playful_banter_spark",
            Self::ProximityEncounter => "proximity_encounter",
        }
    }

    /// 每类触发器的基础显著度（越高越值得开口）
    pub fn base_salience(self) -> f64 {
        match self {
            Self::DiscoveryShare => 0.64,
            Self::SharedMomentResonance => 0.58,
            Self::PeerStateShift => 0.54,
            Self::ThoughtThreadConsult => 0.62,
            Self::ProximityEncounter => 0.56,
            Self::PlayfulBanterSpark => 0.50,
        }
    }

    /// 发起方最低社交电量门槛
    pub fn min_source_battery(self) -> f32 {
        match self {
            Self::DiscoveryShare | Self::ThoughtThreadConsult => 0.30,
            Self::SharedMomentResonance | Self::PeerStateShift | Self::ProximityEncounter => 0.34,
            Self::PlayfulBanterSpark => 0.40,
        }
    }

    /// 该类触发器对应的每对角色基础冷却（秒）
    pub fn base_pair_cooldown_secs(self) -> f64 {
        match self {
            Self::DiscoveryShare => 8.0 * 60.0,
            Self::SharedMomentResonance => 10.0 * 60.0,
            Self::PeerStateShift => 12.0 * 60.0,
            Self::ThoughtThreadConsult => 8.0 * 60.0,
            Self::ProximityEncounter => 15.0 * 60.0,
            Self::PlayfulBanterSpark => 12.0 * 60.0,
        }
    }
}

/// 单个候选在线室友的上下文快照
#[derive(Debug, Clone)]
pub struct PeerCandidate {
    pub id: String,
    pub name: String,
    pub intimacy: f64,
    pub target_social_battery: f32,
    pub last_pair_interaction_at: f64,
    /// 同伴最近刚回到 Online 的秒数（例如从 Busy/Rest 切回 Online 不足 5 分钟）
    pub recently_returned_secs: Option<f64>,
}

/// 评估跨角色触发器所需的全部确定性输入
#[derive(Debug, Clone)]
pub struct PeerSocialInput {
    pub source_id: String,
    pub now: f64,
    pub user_present: bool,
    pub is_user_chatting: bool,
    pub secs_since_user_interaction: f64,
    pub user_idle_seconds: f64,
    pub proactivity: f64,
    pub speak_ratio: f64,
    /// 发起方情绪（均在 [0, 1]）
    pub curiosity: f64,
    pub joy: f64,
    pub closeness: f64,
    pub loneliness: f64,
    pub source_life: OwnLifeSnapshot,
    /// 本轮可用的新鲜发现（若针对具体同伴尚未分享）
    pub unshared_discovery: Option<FreshDiscovery>,
    /// 刚刚发生的共享桌面/世界瞬间描述（例如切歌、下雨、用户刚离开等）
    pub shared_moment: Option<String>,
    pub candidates: Vec<PeerCandidate>,
}

/// 评估通过后产出的跨角色交流提案
#[derive(Debug, Clone)]
pub struct PeerSocialProposal {
    pub kind: PeerTriggerKind,
    pub target_id: String,
    pub target_name: String,
    pub score: f64,
    pub topic: String,
    pub anchor_fact: String,
    pub discovery_id: Option<String>,
}

/// 每对角色的最近自治发起时间戳，避免同一对室友短时间内连环打招呼
static PAIR_LAST_INITIATED: Lazy<Mutex<HashMap<String, f64>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

fn canonical_pair_key(a: &str, b: &str) -> String {
    if a <= b {
        format!("{a}:{b}")
    } else {
        format!("{b}:{a}")
    }
}

/// 记录一对角色刚完成了自治跨角色发起（用于每对冷却）
pub fn record_pair_initiated(a: &str, b: &str, now: f64) {
    let mut map = PAIR_LAST_INITIATED.lock();
    map.retain(|_, ts| now - *ts < 7200.0);
    map.insert(canonical_pair_key(a, b), now);
}

/// 在生成之前原子预占一对角色的这次自治发起：冷却窗口内该角色对已有发起（任一方向）则返回 false。
///
/// 与 `record_pair_initiated` 的区别是「检查 + 写入」在同一把锁内完成。两个角色的 tick
/// 并行时只有先到者通过，否则双方都会先通过冷却检查、再各自生成，最终互相对着分享同一件事。
pub fn try_claim_pair_initiation(a: &str, b: &str, now: f64, cooldown_secs: f64) -> bool {
    claim_pair_in(&mut PAIR_LAST_INITIATED.lock(), a, b, now, cooldown_secs)
}

fn claim_pair_in(
    map: &mut HashMap<String, f64>,
    a: &str,
    b: &str,
    now: f64,
    cooldown_secs: f64,
) -> bool {
    map.retain(|_, ts| now - *ts < 7200.0);
    let key = canonical_pair_key(a, b);
    if map
        .get(&key)
        .is_some_and(|last| (now - *last).max(0.0) < cooldown_secs)
    {
        return false;
    }
    map.insert(key, now);
    true
}

/// 释放一次预占（生成失败时调用）：仅当表中仍是本次预占的时间戳才清除，避免误删他人记录。
pub fn release_pair_claim(a: &str, b: &str, claimed_at: f64) {
    release_pair_in(&mut PAIR_LAST_INITIATED.lock(), a, b, claimed_at);
}

fn release_pair_in(
    map: &mut HashMap<String, f64>,
    a: &str,
    b: &str,
    claimed_at: f64,
) -> bool {
    let key = canonical_pair_key(a, b);
    if map
        .get(&key)
        .is_some_and(|ts| (*ts - claimed_at).abs() < f64::EPSILON)
    {
        map.remove(&key);
        return true;
    }
    false
}

#[cfg(test)]
pub fn clear_pair_history_for_test() {
    PAIR_LAST_INITIATED.lock().clear();
}

/// 根据目标角色性格计算发现主题的天然亲和度加成 [0.0, 0.16]
///
/// 优先读取角色包 `prompts/topic_interests.json` 中的 `peer_affinity_keywords` 数组，
/// 缺省时切分其 `zh`/`en`/`ja` 兴趣标签作通用关键词匹配，不再在核心代码里硬编码角色 ID。
pub fn topic_peer_affinity(target_id: &str, title: &str, tags: &[String]) -> f64 {
    let combined = format!("{} {}", title, tags.join(" ")).to_lowercase();
    let raw = crate::character_packages::text(&target_id.to_ascii_lowercase(), "topic_interests.json");
    let keywords: Vec<String> = serde_json::from_str::<serde_json::Value>(&raw)
        .ok()
        .map(|value| {
            if let Some(arr) = value.get("peer_affinity_keywords").and_then(|v| v.as_array()) {
                arr.iter()
                    .filter_map(|v| v.as_str())
                    .map(|s| s.trim().to_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect()
            } else {
                ["zh", "en", "ja"]
                    .iter()
                    .filter_map(|lang| value.get(*lang).and_then(|v| v.as_str()))
                    .flat_map(|s| s.split(['/', '、', ',']))
                    .map(|s| s.trim().to_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect()
            }
        })
        .unwrap_or_default();
    if keywords.iter().any(|k| combined.contains(k.as_str())) {
        0.14
    } else {
        0.04
    }
}

/// 拟人化桌宠社交触发决策器（纯确定性评分，零额外 LLM 成本）
pub struct PeerSocialOrchestrator;

impl PeerSocialOrchestrator {
    /// 录取门槛：高于此综合共振分才生成一次跨角色开口
    pub const ADMISSION_THRESHOLD: f64 = 0.50;

    /// 从所有在线同伴与当前生活/世界状态中，选出最自然合理的一次跨角色交流提案。
    pub fn evaluate(input: &PeerSocialInput) -> Option<PeerSocialProposal> {
        if input.candidates.is_empty()
            || input.proactivity <= 0.05
            || input.is_user_chatting
            || input.source_life.peer_chats_today >= DAILY_PEER_INITIATION_CAP
        {
            return None;
        }

        // 用户礼让门控：用户刚和角色说过话（< 60s）时，优先让位给用户交流或旁观插话，不另起旁白私聊
        if input.user_present && input.secs_since_user_interaction < 60.0 {
            return None;
        }

        // 发言均衡系数：近 10 分钟说得越多越克制，避免单方面刷屏
        let fairness = (1.15 - (input.speak_ratio - 0.5).clamp(-0.4, 0.5) * 0.7).clamp(0.70, 1.25);

        // 用户不在、处于放松空闲、或已有一段时间未和桌宠对话时，同住伙伴之间更自然地互动
        let context_boost = if !input.user_present {
            0.14
        } else if input.user_idle_seconds >= 180.0 {
            0.08
        } else if input.secs_since_user_interaction >= 180.0 {
            0.06
        } else {
            0.0
        };

        // 正向情绪共振分：好奇心、开心分享欲与亲近感是核心动力，轻度孤单仅作辅助
        let emotional_drive = 0.16 * input.curiosity.clamp(0.0, 1.0)
            + 0.12 * input.joy.clamp(0.0, 1.0)
            + 0.12 * input.closeness.clamp(0.0, 1.0)
            + 0.08 * input.loneliness.clamp(0.0, 0.7);

        let pair_history = PAIR_LAST_INITIATED.lock().clone();
        let saturation_mult = 1.0 + (input.source_life.peer_chats_today as f64 * 0.12).min(1.2);

        let mut best: Option<PeerSocialProposal> = None;

        for peer in &input.candidates {
            if peer.id == input.source_id || peer.target_social_battery < 0.25 {
                continue;
            }
            let pair_key = canonical_pair_key(&input.source_id, &peer.id);
            let last_pair_ts = pair_history
                .get(&pair_key)
                .copied()
                .unwrap_or(0.0)
                .max(peer.last_pair_interaction_at);
            let pair_elapsed = if last_pair_ts > 0.0 {
                (input.now - last_pair_ts).max(0.0)
            } else {
                f64::MAX
            };

            let intimacy_bonus = ((peer.intimacy.clamp(0.0, 1.0) - 0.25) * 0.20).clamp(-0.03, 0.14);
            let battery_factor = ((input.source_life.social_battery as f64) * 0.65
                + (peer.target_social_battery as f64) * 0.35)
                .clamp(0.3, 1.0);

            // 逐类候选评估，择优取最自然的一条
            let mut try_candidate = |kind: PeerTriggerKind,
                                     topic: String,
                                     anchor_fact: String,
                                     extra_affinity: f64,
                                     discovery_id: Option<String>| {
                if input.source_life.social_battery < kind.min_source_battery() {
                    return;
                }
                let required_cooldown = kind.base_pair_cooldown_secs() * saturation_mult
                    * if !input.user_present { 0.75 } else { 1.0 };
                if pair_elapsed < required_cooldown {
                    return;
                }
                let raw = (kind.base_salience()
                    + emotional_drive
                    + intimacy_bonus
                    + context_boost
                    + extra_affinity)
                    * battery_factor
                    * fairness
                    * (0.75 + 0.25 * input.proactivity.clamp(0.0, 1.0));
                if raw >= Self::ADMISSION_THRESHOLD
                    && best.as_ref().is_none_or(|prev| raw > prev.score)
                {
                    best = Some(PeerSocialProposal {
                        kind,
                        target_id: peer.id.clone(),
                        target_name: peer.name.clone(),
                        score: raw,
                        topic,
                        anchor_fact,
                        discovery_id,
                    });
                }
            };

            // 1. 新鲜发现分享（最有人味：自己刚读到/刷到好玩的，随口抛给对味的室友）
            if let Some(disc) = &input.unshared_discovery {
                if !disc.shared_with_peers.iter().any(|p| p == &peer.id) {
                    let aff = topic_peer_affinity(&peer.id, &disc.title, &disc.tags);
                    try_candidate(
                        PeerTriggerKind::DiscoveryShare,
                        disc.title.clone(),
                        format!("你刚自己留意到的一点：{}", disc.takeaway),
                        aff,
                        Some(disc.id.clone()),
                    );
                }
            }

            // 2. 共同目击共鸣（两人都在桌面看到的变化：换歌、天气、用户离座等）
            if let Some(moment) = input.shared_moment.as_deref().filter(|s| !s.trim().is_empty()) {
                try_candidate(
                    PeerTriggerKind::SharedMomentResonance,
                    "共同观察".to_string(),
                    moment.to_string(),
                    0.06,
                    None,
                );
            }

            // 3. 室友刚结束 Busy/Rest 回到桌面
            if let Some(returned_secs) = peer.recently_returned_secs {
                if returned_secs <= 300.0 {
                    try_candidate(
                        PeerTriggerKind::PeerStateShift,
                        format!("{}刚回到桌面", peer.name),
                        format!("{} 刚才从忙碌/休息状态回到了桌面上。", peer.name),
                        0.05,
                        None,
                    );
                }
            }

            // 4. 轻松日常搭话（高电量 + 用户离场/空闲/较久未和桌宠交流；同住室友即便刚认识也可轻松寒暄）
            if !input.user_present
                || input.user_idle_seconds >= 120.0
                || input.secs_since_user_interaction >= 180.0
            {
                let focus_hint = if input.source_life.focus.detail.is_empty() {
                    format!("和 {} 都在桌面上待着，气氛挺松弛", peer.name)
                } else {
                    format!("你刚才在关注「{}」，正好 {} 也在旁边", input.source_life.focus.detail, peer.name)
                };
                try_candidate(
                    PeerTriggerKind::PlayfulBanterSpark,
                    "日常闲聊".to_string(),
                    focus_hint,
                    (input.source_life.curiosity_energy as f64) * 0.08,
                    None,
                );
            }
        }

        best
    }

    /// 把提案渲染成注入主动生成器的结构化轻指引（供 `try_llm_content` 的 thought_proposal 槽位使用）
    pub fn format_proposal_hint(proposal: &PeerSocialProposal, lang: &str) -> String {
        let intent_desc = match (crate::pipeline::prompt_modules::normalize_lang(lang), proposal.kind) {
            ("en", PeerTriggerKind::DiscoveryShare) => "Share one genuinely interesting thing you recently read or spotted with your housemate in a casual, natural line.",
            ("en", PeerTriggerKind::SharedMomentResonance) => "React casually to this shared desktop/world moment with your housemate—one crisp observation or playful quip.",
            ("en", PeerTriggerKind::PeerStateShift) => "Your housemate just popped back onto the desktop; greet her lightly or ask casually how her break/reading went.",
            ("en", PeerTriggerKind::PlayfulBanterSpark) => "Toss a light, natural roommate remark or banter spark from your current mood/focus—keep it effortless and brief.",
            ("en", _) => "Start a brief, natural roommate exchange anchored in the supplied context.",
            ("ja", PeerTriggerKind::DiscoveryShare) => "最近自分が見つけた面白い話題を、同居人に軽く自然に一言シェアする。",
            ("ja", PeerTriggerKind::SharedMomentResonance) => "二人で一緒に見ているデスクトップや世界のちょっとした変化に、自然な一言で反応する。",
            ("ja", PeerTriggerKind::PeerStateShift) => "同居人が戻ってきたばかりなので、気楽に軽く声をかける。",
            ("ja", PeerTriggerKind::PlayfulBanterSpark) => "今の気分や関心から、同居人へ軽い一言を自然に投げかける。",
            ("ja", _) => "同居人へ自然で短い一言を投げかける。",
            (_, PeerTriggerKind::DiscoveryShare) => "把你近期真实看到的新鲜事，用熟人室友的口吻轻快地抛给对方，一句具体好玩的点就够，不必强迫追问。",
            (_, PeerTriggerKind::SharedMomentResonance) => "就你们俩共同看到的这个小变化随口和室友搭一句，轻松自然，像坐同桌顺口一说。",
            (_, PeerTriggerKind::PeerStateShift) => "室友刚忙完/歇完回到桌面，随口打个轻松招呼或顺口问一句，不必客套。",
            (_, PeerTriggerKind::PlayfulBanterSpark) => "顺着你此刻的兴致或刚在琢磨的小事，自然跟室友开个轻巧话头，不生硬找话题、不抱怨用户。",
            (_, _) => "像熟悉室友一样自然说一句具体的话；不合适就选择 DONT_NOTIFY。",
        };
        serde_json::json!({
            "trigger_kind": proposal.kind.as_str(),
            "listener_id": proposal.target_id,
            "listener_name": proposal.target_name,
            "topic": proposal.topic,
            "grounded_cue": proposal.anchor_fact,
            "instruction": intent_desc,
            "boundaries": "Keep it short, lively, and in-character. Never complain about the user, expose private user secrets, or invent offline physical acts."
        })
        .to_string()
    }
}

/// 跨角色多轮微对话节拍器：控制自然 2–3 回合聊完即止与拟人停顿。
pub struct PeerExchangePacer;

impl PeerExchangePacer {
    /// 判断一次跨角色对话是否应该自然续接下一拍（hop 从 1 开始：1=首条发起后的首次回复）
    pub fn should_continue_hop(
        hop: u8,
        reply_should_continue: bool,
        response_mode: &str,
        reply_text: &str,
        next_speaker_battery: f32,
        user_present: bool,
    ) -> bool {
        if hop >= MAX_AUTONOMOUS_PEER_HOPS {
            return false;
        }
        if !reply_should_continue || response_mode != "speak" || reply_text.trim().is_empty() {
            return false;
        }
        // 用户在场时最多自然来回 2 拍（避免桌面上连发太吵）；用户离场时允许聊满 3 拍
        let max_hops_for_scene = if user_present { 2 } else { MAX_AUTONOMOUS_PEER_HOPS };
        if hop >= max_hops_for_scene {
            return false;
        }
        // 下一轮发言者社交电量不足时自然收住
        let min_battery = if hop == 1 { 0.25 } else { 0.42 };
        next_speaker_battery >= min_battery
    }

    /// 拟人停顿毫秒数（2.4s ~ 4.4s），让用户能看清每条气泡且不显得像机器秒回
    pub fn pacing_delay_ms(hop: u8, reply_chars: usize) -> u64 {
        let reading_ms = ((reply_chars as u64).min(60) * 35).clamp(800, 2100);
        let base = if hop <= 1 { 1600 } else { 2000 };
        (base + reading_ms).clamp(2400, 4400)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mind::own_life::{LifeEventKind, LifeFocus};

    fn sample_life(battery: f32) -> OwnLifeSnapshot {
        OwnLifeSnapshot {
            focus: LifeFocus::default(),
            social_battery: battery,
            curiosity_energy: 0.7,
            has_unshared_user_discovery: false,
            has_unshared_peer_discovery: true,
            recent_activity_count: 1,
            last_peer_chat_at: 0,
            peer_chats_today: 0,
        }
    }

    fn base_input(now: f64) -> PeerSocialInput {
        PeerSocialInput {
            source_id: "vivian".into(),
            now,
            user_present: true,
            is_user_chatting: false,
            secs_since_user_interaction: 240.0,
            user_idle_seconds: 240.0,
            proactivity: 0.8,
            speak_ratio: 0.5,
            curiosity: 0.7,
            joy: 0.65,
            closeness: 0.7,
            loneliness: 0.1,
            source_life: sample_life(0.8),
            unshared_discovery: None,
            shared_moment: None,
            candidates: vec![PeerCandidate {
                id: "nana".into(),
                name: "Nana".into(),
                intimacy: 0.75,
                target_social_battery: 0.8,
                last_pair_interaction_at: 0.0,
                recently_returned_secs: None,
            }],
        }
    }

    #[test]
    fn happy_curious_pet_with_fresh_discovery_triggers_discovery_share() {
        clear_pair_history_for_test();
        let mut input = base_input(10_000.0);
        input.unshared_discovery = Some(FreshDiscovery {
            id: "disc:1".into(),
            kind: LifeEventKind::Reading,
            title: "好听的独立音乐合集".into(),
            takeaway: "雨天配 Lo-fi 钢琴特别搭".into(),
            tags: vec!["music".into()],
            discovered_at: 9_900,
            shared_with_user: false,
            queued_for_user_thought: false,
            shared_with_peers: vec![],
        });
        let proposal = PeerSocialOrchestrator::evaluate(&input).expect("should spark discovery share");
        assert_eq!(proposal.kind, PeerTriggerKind::DiscoveryShare);
        assert_eq!(proposal.target_id, "nana");
        assert_eq!(proposal.discovery_id.as_deref(), Some("disc:1"));
    }

    #[test]
    fn default_housemates_spark_banter_when_user_quiet_even_at_initial_intimacy() {
        clear_pair_history_for_test();
        let input = PeerSocialInput {
            source_id: "vivian".into(),
            now: 40_000.0,
            user_present: true,
            is_user_chatting: false,
            secs_since_user_interaction: 240.0,
            user_idle_seconds: 15.0, // user active in other apps, not chatting with pets
            proactivity: 0.5,
            speak_ratio: 0.5,
            curiosity: 0.45,
            joy: 0.35,
            closeness: 0.35,
            loneliness: 0.15,
            source_life: OwnLifeSnapshot {
                focus: LifeFocus::default(),
                social_battery: 0.78,
                curiosity_energy: 0.60,
                has_unshared_user_discovery: false,
                has_unshared_peer_discovery: false,
                recent_activity_count: 0,
                last_peer_chat_at: 0,
                peer_chats_today: 0,
            },
            unshared_discovery: None,
            shared_moment: None,
            candidates: vec![PeerCandidate {
                id: "nana".into(),
                name: "Nana".into(),
                intimacy: 0.15,
                target_social_battery: 0.78,
                last_pair_interaction_at: 0.0,
                recently_returned_secs: None,
            }],
        };
        let proposal = PeerSocialOrchestrator::evaluate(&input)
            .expect("default housemates should be able to initiate playful banter");
        assert_eq!(proposal.kind, PeerTriggerKind::PlayfulBanterSpark);
        assert_eq!(proposal.target_id, "nana");
    }

    #[test]
    fn active_user_chat_or_low_battery_blocks_peer_initiation() {
        clear_pair_history_for_test();
        let mut input = base_input(20_000.0);
        input.shared_moment = Some("用户刚切到一首新歌".into());
        input.is_user_chatting = true;
        assert!(PeerSocialOrchestrator::evaluate(&input).is_none());

        input.is_user_chatting = false;
        input.secs_since_user_interaction = 20.0;
        assert!(PeerSocialOrchestrator::evaluate(&input).is_none());

        input.secs_since_user_interaction = 200.0;
        input.source_life.social_battery = 0.15;
        assert!(PeerSocialOrchestrator::evaluate(&input).is_none());
    }

    #[test]
    fn pair_cooldown_prevents_back_to_back_spam() {
        clear_pair_history_for_test();
        let mut input = base_input(30_000.0);
        input.shared_moment = Some("外面开始下雨了".into());
        let first = PeerSocialOrchestrator::evaluate(&input);
        assert!(first.is_some());

        record_pair_initiated("vivian", "nana", 30_000.0);
        input.now = 30_120.0; // only 2 min later
        assert!(PeerSocialOrchestrator::evaluate(&input).is_none());
    }

    #[test]
    fn pair_claim_blocks_mutual_initiation_before_generation() {
        // 用局部表验证：全局表会被并行测试的 clear 互相干扰
        let mut map = HashMap::new();
        assert!(claim_pair_in(&mut map, "deepseek", "chatgpt", 1_000.0, 480.0));
        // 反方向在冷却窗口内被同一把锁挡住，不会对向互发
        assert!(!claim_pair_in(&mut map, "chatgpt", "deepseek", 1_001.0, 480.0));
        // 生成失败释放预占后可以重新发起
        assert!(release_pair_in(&mut map, "deepseek", "chatgpt", 1_000.0));
        assert!(claim_pair_in(&mut map, "chatgpt", "deepseek", 1_002.0, 480.0));
    }

    #[test]
    fn exchange_pacer_bounds_hops_by_user_presence_and_battery() {
        // User present: allows hop 1 -> 2, stops at hop 2
        assert!(PeerExchangePacer::should_continue_hop(1, true, "speak", "哈哈真的假的", 0.6, true));
        assert!(!PeerExchangePacer::should_continue_hop(2, true, "speak", "那可不", 0.8, true));
        // User away: allows up to hop 2 -> 3 when battery is healthy
        assert!(PeerExchangePacer::should_continue_hop(2, true, "speak", "那可不", 0.6, false));
        assert!(!PeerExchangePacer::should_continue_hop(3, true, "speak", "行吧", 0.9, false));
        // Low battery stops continuation
        assert!(!PeerExchangePacer::should_continue_hop(1, true, "speak", "嗯呢", 0.1, false));
    }
}
