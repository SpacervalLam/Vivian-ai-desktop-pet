//! 记忆过滤器：区分临时话题与长期偏好，避免跨会话强行关联无关话题。
//!
//! 核心流程：检测新会话 → 过滤临时话题 → 仅保留长期偏好，并按时间衰减计权。
//! 文本判定基于 jieba 分词 + 词性标注。

use chrono::{DateTime, Local};
use jieba_rs::Tag;
use uuid::Uuid;

use super::relaxation::RelaxationLadder;
use super::types::{current_timestamp, MemoryItem};

/// 长期偏好判定的最小内容长度
const LONG_TERM_MIN_LEN: usize = 8;

/// 临时话题判定的短陈述阈值
const TEMPORARY_SHORT_THRESHOLD: usize = 20;

/// 权重过低的截断阈值
const MIN_MEMORY_WEIGHT: f64 = 0.01;

/// 放松阶梯最小结果数：strict 路径返回少于此值时逐级放宽约束。
///
const RELAXATION_MIN_RESULTS: usize = 3;

/// 作者亲写的自我肌理在新会话候选里的固定名额。
///
/// 这类条目的 importance 天生就低（0.25~0.65），永远过不了 strict 阶段的
/// 0.7 门槛，而阶梯在核心设定（0.75~0.9）满足 min_results 后就不再放宽；
/// 若不单独留名额，她自己的日常碎片在每次新会话都会被整体排除。
/// 只留 1 个：自我肌理是背景质感，不该挤掉关于用户的事实。
const AUTHORED_SELF_QUOTA: usize = 1;

/// 自我肌理进入新会话的最低 importance。
///
/// 不用 0.7：该阈值是为「关于用户的事实」设计的。种子文件里这批条目本身
/// 就横跨 0.2~0.65——0.2 是最低的那条（「找一个忘了的视频」这类无关紧要的
/// 碎片），阈值高于它会让豁免形同虚设。真正决定「谁进来」的是配额里的
/// 按 importance 排序，不是这道下限。
const AUTHORED_SELF_MIN_IMPORTANCE: f64 = 0.2;

/// 记忆过滤器：跨会话过滤临时话题、保留长期偏好的核心组件。
pub struct MemoryFilter {
    /// 上次交互时间；None 表示首次交互
    last_interaction_time: Option<DateTime<Local>>,
    /// 当前会话 ID，用于区分语义上断开的对话片段
    pub last_session_id: Option<String>,
    /// 最近一次会话的关键词，用于判断主题连续性
    last_topic_keywords: Vec<String>,
}

/// jieba 分词 + 词性标注。返回 `Tag` 列表，每个元素含 `word` 和 `tag`。
/// 词性首字母：r=代词、t=时间词、y=语气词、v=动词、n=名词、a=形容词、d=副词。
fn tag_tokens(text: &str) -> Vec<Tag<'_>> {
    super::tokenize::jieba().tag(text, true)
}

/// 是否为疑问句：含语气词"吗/呢/吧"（词性 `y`）或疑问代词（词性 `r`）。
fn is_question(tokens: &[Tag<'_>]) -> bool {
    tokens.iter().any(|t| {
        matches!(t.word, "吗" | "呢" | "吧") && t.tag.starts_with('y')
    }) || tokens.iter().any(|t| {
        matches!(t.word, "怎么" | "什么" | "为什么" | "哪" | "哪里" | "怎样")
            && t.tag.starts_with('r')
    })
}

/// 提取实词关键词（用于话题交集判定）。保留名词/动词/形容词/副词，过滤虚词与单字。
fn content_keywords(text: &str) -> Vec<String> {
    let tokens = tag_tokens(text);
    tokens
        .into_iter()
        .filter(|t| {
            matches!(t.tag.chars().next(), Some('n') | Some('v') | Some('a') | Some('d'))
                && t.word.chars().count() >= 2
        })
        .map(|t| t.word.to_string())
        .collect()
}

impl MemoryFilter {
    pub fn new() -> Self {
        Self {
            last_interaction_time: None,
            last_session_id: None,
            last_topic_keywords: Vec::new(),
        }
    }

    fn update_session_state(&mut self, current_keywords: Vec<String>) {
        self.last_topic_keywords = current_keywords;
        self.last_interaction_time = Some(Local::now());
        if self.last_session_id.is_none() {
            self.last_session_id = Some(Uuid::new_v4().to_string());
        }
    }

    fn start_new_session(&mut self, current_keywords: Vec<String>) {
        self.last_session_id = Some(Uuid::new_v4().to_string());
        self.last_topic_keywords = current_keywords;
        self.last_interaction_time = Some(Local::now());
    }

    /// 是否为新会话：以 ConversationManager 状态机为唯一真相源
    ///
    /// 判定规则：
    /// - 会话不存在（首次交互）→ 新会话
    /// - 会话刚创建（rounds ≤ 1 或 state == Created）→ 新会话
    /// - 会话已关闭（Closed）→ 新会话
    /// - 会话 Active 且 rounds > 1 → 老会话
    ///
    /// 判定只看会话状态，不看用户输入——时间间隔、问候语、短输入、话题断裂
    /// 这些启发式都不参与。
    pub fn is_new_session(&self, char_id: &str) -> bool {
        let mgr = &crate::conversation::CONVERSATION_MANAGER;
        match mgr.get("user", char_id) {
            None => true,
            Some(conv) => {
                conv.state == crate::conversation::ConversationState::Created
                    || conv.state == crate::conversation::ConversationState::Closed
                    || conv.rounds <= 1
            }
        }
    }

    /// 是否为长期偏好：含第一人称代词"我"（词性 `r`）+ 长度 ≥8 + 非疑问句。
    pub fn is_long_term_preference(content: &str) -> bool {
        let tokens = tag_tokens(content);
        let has_first_person = tokens
            .iter()
            .any(|t| t.word == "我" && t.tag.starts_with('r'));
        let has_reasonable_length = content.chars().count() >= LONG_TERM_MIN_LEN;
        let is_not_question = !is_question(&tokens);
        has_first_person && has_reasonable_length && is_not_question
    }

    /// 是否为临时话题：含时间词（词性 `t`）或长度 <20。
    pub fn is_temporary_topic(content: &str) -> bool {
        let tokens = tag_tokens(content);
        let has_time_word = tokens.iter().any(|t| t.tag.starts_with('t'));
        let is_short_statement = content.chars().count() < TEMPORARY_SHORT_THRESHOLD;
        has_time_word || is_short_statement
    }

    /// 获取记忆年龄（小时）。
    pub fn memory_age_hours(memory: &MemoryItem) -> f64 {
        let now = current_timestamp();
        ((now - memory.timestamp).max(0.0)) / 3600.0
    }

    /// 是否属于长期类记忆：tags 命中长期类标签，或 memory_type 本身即长期类。
    ///
    /// 种子记忆把 important_event / long_term 写在 memory_type 字段（tags 是
    /// world_canon/backstory 等叙事标签），仅查 tags 会把角色前史种子全部漏判，
    /// 导致新会话严格过滤（RelaxationLadder）把"创造者"这类核心设定记忆淘汰。
    pub fn is_tagged_long_term(memory: &MemoryItem) -> bool {
        let tag_hit = memory.tags.iter().any(|tag| {
            matches!(tag.to_lowercase().as_str(),
                "long_term" | "summary" | "identity" | "preference" | "important_event" | "knowledge" | "user_preferences" | "user_identity"
            )
        });
        tag_hit || matches!(
            memory.memory_type.to_lowercase().as_str(),
            "long_term" | "important_event" | "preference" | "identity" | "knowledge" | "session_summary"
        )
    }

    pub fn is_tagged_temporary(memory: &MemoryItem) -> bool {
        memory.tags.iter().any(|tag| {
            matches!(tag.to_lowercase().as_str(),
                "temporary" | "turn" | "session" | "keyword" | "short" | "recent"
            )
        })
    }

    /// 是否为「作者亲写的自我肌理」：角色自己的日常碎片与性格缺陷。
    ///
    /// 与「关于用户的事实」相对：它不指向任何用户信息，只说明她是什么样的人
    /// （收藏癖、三分钟热度、嘴硬、半夜点到一个奇怪网站……）。种子文件用
    /// `personal` / `daily_fragment` / `flaw` 三个标签标注这批条目。
    ///
    /// 之所以要单独识别，是因为两条通用规则都会误伤它：
    /// 种子生命周期衰减把它压到统一下限，新会话过滤又要求 importance ≥ 0.7。
    pub fn is_authored_self_texture(memory: &MemoryItem) -> bool {
        memory.tags.iter().any(|tag| {
            matches!(tag.to_lowercase().as_str(), "personal" | "daily_fragment" | "flaw")
        })
    }

    /// 计算记忆权重：长期偏好基础 1.0 慢衰减，临时话题基础 0.3 快衰减；
    /// 超过 1 小时的临时话题额外减半。
    pub fn calculate_memory_weight(memory: &MemoryItem) -> f64 {
        let hours = Self::memory_age_hours(memory);

        let (base_weight, half_life_hours) = if Self::is_tagged_long_term(memory)
            || Self::is_long_term_preference(&memory.content)
        {
            (1.0, 90.0 * 24.0)
        } else {
            (0.3, 12.0)
        };

        // Exponential decay preserves a weak signal instead of collapsing old but
        // valid memories to an exact zero after a fixed cutoff.
        let time_decay = 0.5_f64.powf(hours / half_life_hours);
        let mut final_weight = base_weight * time_decay;

        if hours > 1.0 && (Self::is_tagged_temporary(memory) || Self::is_temporary_topic(&memory.content)) {
            final_weight *= 0.5;
        }

        final_weight.clamp(0.0, 1.0)
    }

    /// 融合检索相关性分数与时效权重的综合排序分。
    ///
    /// 当记忆带有检索管线写入的相关性分（`temporal_adjusted_score` / `fused_score` /
    /// `combined_score`）时，以相关性为主导、时效权重仅作温和调制 `score * (0.45 + 0.55 * w)`，
    /// 避免纯时间权重推翻混合检索与五因子重排的排序结果；无检索分时退回纯 `calculate_memory_weight`。
    pub fn calculate_retrieval_rank(memory: &MemoryItem) -> f64 {
        let time_weight = Self::calculate_memory_weight(memory);
        let retrieval_score = memory
            .metadata
            .get("temporal_adjusted_score")
            .or_else(|| memory.metadata.get("fused_score"))
            .or_else(|| memory.metadata.get("combined_score"))
            .and_then(|v| v.as_f64())
            .filter(|s| s.is_finite() && *s > 0.0);
        match retrieval_score {
            Some(score) => score * (0.45 + 0.55 * time_weight),
            None => time_weight,
        }
    }

    /// 新会话时仅保留偏好/身份类且重要性 ≥ 0.7 的记忆。
    ///
    /// 例外：作者亲写的自我肌理不适用 0.7 门槛。该门槛是为「关于用户的事实」
    /// 设计的——比起把用户档案记错，漏掉一条人物肌理只是少了点生气。若让她
    /// 自己的日常碎片也用同一把尺子，新会话一开始就把她最像人的那批素材删光。
    pub fn filter_for_session(
        &mut self,
        memories: Vec<MemoryItem>,
        is_new_session: bool,
    ) -> Vec<MemoryItem> {
        if is_new_session {
            memories
                .into_iter()
                .filter(|m| {
                    if Self::is_authored_self_texture(m) {
                        return m.importance >= AUTHORED_SELF_MIN_IMPORTANCE;
                    }
                    let is_preference_or_identity = Self::is_tagged_long_term(m)
                        || m.tags.iter().any(|t| {
                            let lower = t.to_lowercase();
                            lower == "preference"
                                || lower == "identity"
                                || lower == "user_preferences"
                                || lower == "user_identity"
                        });
                    is_preference_or_identity && m.importance >= 0.7
                })
                .collect()
        } else {
            memories
        }
    }

    /// 获取过滤后的记忆列表（带权重）。新会话且未提及旧话题时仅返回长期偏好；
    /// 否则返回按权重排序的记忆，截断到 k 条。
    pub fn get_filtered_memories(
        &mut self,
        user_input: &str,
        memories: Vec<MemoryItem>,
        k: usize,
        char_id: &str,
    ) -> Vec<(MemoryItem, f64)> {
        let current_keywords: Vec<String> = content_keywords(user_input);
        let is_new_session = self.is_new_session(char_id);

        if self.last_interaction_time.is_none() || is_new_session {
            self.start_new_session(current_keywords.clone());
        } else {
            self.update_session_state(current_keywords.clone());
        }

        if memories.is_empty() {
            return Vec::new();
        }

        let user_mentioned_topic = memories.iter().any(|m| {
            let memory_keywords = content_keywords(&m.content);
            memory_keywords
                .iter()
                .any(|kw| current_keywords.iter().any(|ik| ik == kw))
        });

        if is_new_session && !user_mentioned_topic {
            return Self::relaxed_strict_filter(&memories, k);
        }

        let mut scored: Vec<(MemoryItem, f64, f64)> = memories
            .into_iter()
            .map(|m| {
                let w = Self::calculate_memory_weight(&m);
                let rank = Self::calculate_retrieval_rank(&m);
                (m, w, rank)
            })
            .filter(|(_, w, _)| *w > MIN_MEMORY_WEIGHT)
            .collect();
        scored.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
        scored.truncate(k);
        scored.into_iter().map(|(m, w, _)| (m, w)).collect()
    }

    /// 放松阶梯各阶谓词（累积：stage N 允许 stage N-1 的全部 + 本阶新放宽条件）。
    ///
    /// 阶梯定义：
    /// - 0 (strict)：长期类 AND importance ≥ 0.7
    /// - 1 (drop_importance_min)：长期类（取消 importance 下限）
    /// - 2 (drop_categories)：长期类 OR importance ≥ 0.5（放宽类别）
    /// - 3 (drop_subjects)：长期类 OR importance ≥ 0.5 OR weight > MIN（放宽 importance）
    /// - 4 (no_filters)：全部
    fn relaxation_allows(stage: usize, m: &MemoryItem) -> bool {
        let long_term = Self::is_tagged_long_term(m) || Self::is_long_term_preference(&m.content);
        match stage {
            0 => long_term && m.importance >= 0.7,
            1 => long_term,
            2 => long_term || m.importance >= 0.5,
            3 => long_term || m.importance >= 0.5 || Self::calculate_memory_weight(m) > MIN_MEMORY_WEIGHT,
            _ => true,
        }
    }

    /// strict 路径的 5 阶放松阶梯：逐级放宽约束直到结果数 ≥ `RELAXATION_MIN_RESULTS`。
    ///
    /// 仅在「新会话且未提及旧话题」时调用。逐阶尝试，首个结果充足的阶梯胜出；
    /// 全部不足时回退到 no_filters（保证有上下文可注入，避免空检索）。
    ///
    /// 阶梯之外额外留出 `AUTHORED_SELF_QUOTA` 个名额给作者亲写的自我肌理：
    /// 核心设定（0.75~0.9）在 stage 0 就满足 min_results，阶梯不会继续放宽，
    /// 而那批 0.25~0.65 的日常碎片此时根本进不了候选。名额单独追加、且放在
    /// 末位，保证它既不挤掉核心设定，又不会在随后的截断里被丢掉。
    fn relaxed_strict_filter(memories: &[MemoryItem], k: usize) -> Vec<(MemoryItem, f64)> {
        let ladder = RelaxationLadder::new(RELAXATION_MIN_RESULTS);
        let allowed = ladder.run(memories, |stage, m| Self::relaxation_allows(stage, m));

        let mut scored: Vec<(MemoryItem, f64)> = allowed
            .into_iter()
            .map(|m| {
                let w = Self::calculate_memory_weight(&m);
                (m, w)
            })
            .collect();
        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

        // 配额条目：尚未出现在核心结果里的自我肌理，按 importance 取最高的若干条
        let mut quota: Vec<MemoryItem> = memories
            .iter()
            .filter(|m| {
                Self::is_authored_self_texture(m)
                    && m.importance >= AUTHORED_SELF_MIN_IMPORTANCE
                    && !scored.iter().any(|(s, _)| s.id == m.id)
            })
            .cloned()
            .collect();
        quota.sort_by(|a, b| {
            b.importance
                .partial_cmp(&a.importance)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        quota.truncate(AUTHORED_SELF_QUOTA.min(k));

        // 先按名额腾出位置再追加，避免追加的条目在截断时被权重排序挤掉
        scored.truncate(k.saturating_sub(quota.len()));
        scored.extend(quota.into_iter().map(|m| {
            let w = Self::calculate_memory_weight(&m);
            (m, w)
        }));
        scored
    }


    /// 重置过滤器状态（用于测试或手动重置会话）。
    pub fn reset(&mut self) {
        self.last_interaction_time = None;
    }
}

impl Default for MemoryFilter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed_item(memory_type: &str, tags: Vec<&str>, importance: f64) -> MemoryItem {
        MemoryItem {
            id: "seed_test".to_string(),
            content: "AlenTinn 创造了我。\n我第一次醒来的时候他就在那里，什么都不说，就看着我。".to_string(),
            granularity: "summary".to_string(),
            memory_type: memory_type.to_string(),
            importance,
            timestamp: current_timestamp(),
            embedding: None,
            tags: tags.into_iter().map(|s| s.to_string()).collect(),
            metadata: serde_json::json!({"source": "system_seed"}),
            related_ids: Vec::new(),
            description: Some("AlenTinn 创造了我".to_string()),
            visit_count: 0,
            last_visit_at: 0.0,
            heat_score: 0.0,
            open_hooks: Vec::new(),
            reinforcement: 0.0,
            disputation: 0.0,
            rein_last_signal_at: 0.0,
            disp_last_signal_at: 0.0,
            sub_zero_days: 0,
            sub_zero_last_increment_date: String::new(),
            user_fact_reinforce_count: 0,
            protected: true,
            episode_id: None,
            consolidated: false,
            rebuttal_grace_remaining: 0,
        }
    }

    /// 种子记忆的 important_event 在 memory_type 而非 tags，须按 type 识别为长期类，
    /// 否则新会话严格过滤会把"创造者"这类核心设定记忆淘汰。
    #[test]
    fn seed_important_event_type_is_long_term() {
        let seed = seed_item("important_event", vec!["world_canon", "backstory", "vivian"], 0.9);
        assert!(MemoryFilter::is_tagged_long_term(&seed));
        // 内容含"什么"会被疑问句启发式拒绝，type 判定是唯一通过路径
        assert!(!MemoryFilter::is_long_term_preference(&seed.content));
        // 权重走长期类基线（≥0.9），而非临时话题基线（0.3）
        assert!(MemoryFilter::calculate_memory_weight(&seed) >= 0.9);
        // 放松阶梯 stage 0（长期类 AND importance ≥ 0.7）直接通过
        assert!(MemoryFilter::relaxation_allows(0, &seed));
    }

    /// 普通对话记忆（short_term）不受 type 判定影响，仍走启发式路径。
    #[test]
    fn short_term_dialogue_not_promoted_by_type() {
        let dialogue = seed_item("short_term", vec!["short_term", "user", "dialogue_turn"], 0.3);
        assert!(!MemoryFilter::is_tagged_long_term(&dialogue));
    }

    #[test]
    fn retrieval_rank_preserves_high_relevance_over_fresh_noise() {
        let now = current_timestamp();
        let mut relevant_old = seed_item("preference", vec!["preference"], 0.8);
        relevant_old.id = "relevant_old".into();
        relevant_old.timestamp = now - 30.0 * 86400.0;
        relevant_old.metadata = serde_json::json!({"fused_score": 0.92});

        let mut fresh_weak = seed_item("preference", vec!["preference"], 0.8);
        fresh_weak.id = "fresh_weak".into();
        fresh_weak.timestamp = now;
        fresh_weak.metadata = serde_json::json!({"fused_score": 0.25});

        assert!(
            MemoryFilter::calculate_retrieval_rank(&relevant_old)
                > MemoryFilter::calculate_retrieval_rank(&fresh_weak),
            "高相关性旧记忆不应被低相关性新记忆挤掉"
        );
    }
}
