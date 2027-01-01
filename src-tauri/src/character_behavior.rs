//! 角色行为参数 —— 按 char_id 索引的本地非 LLM 控制参数。
//!
//! 这些参数控制主动发话反馈幅度、MoodDriven 触发阈值、亲密度冷却系数、
//! 安静模式触发阈值、表情触发冷却等本地行为，让不同角色表现出不同的节奏感。
//!
//! 多角色去同步策略参数（A~F）也在此定义，确保两个角色的主动问候时机自然错开。

use crate::proactive::triggers::ProactiveTrigger;

// ============ 策略 A：Tick 相位抖动 ============

/// Tick 间隔抖动范围（乘数）
///
/// 每次 tick 返回的 recommended_next_interval_ms 会乘以 [min, max] 内的随机因子，
/// 让两个角色的 tick 相位在几轮后自然漂移、不再收敛。
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct TickJitterConfig {
    pub min: f64,
    pub max: f64,
}

// ============ 策略 B：性格驱动 TimingJudger 权重 ============

/// 角色专属的 TimingJudger 维度权重（总和应为 1.0）
///
/// Vivian 偏重 idle（忍不住在用户空闲时开口），Nana 偏重 time-of-day（按作息规律关心人）。
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct TimingWeights {
    pub idle: f64,
    pub schedule: f64,
    pub time: f64,
    pub cooldown: f64,
    pub frequency: f64,
}

/// 角色专属的触发阈值/冷却/概率修正系数
///
/// 乘在 TriggerThrottle 的基准值上，让同一种触发器在不同角色身上表现不同。
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct TriggerModifiers {
    /// 阈值乘数（>1.0 更难触发）
    pub threshold_mult: f64,
    /// 冷却乘数（>1.0 冷却更久）
    pub cooldown_mult: f64,
    /// 概率乘数（<1.0 概率更低）
    pub probability_mult: f64,
}

// ============ 策略 C：说话欲望累积器 ============

/// 说话欲望（speech_desire）参数
///
/// 每个 tick 按性格参数自动增减，成功说话后归零。
/// 当 speech_desire < threshold 时跳过所有 greeting 类触发。
/// 两个角色增长曲线不同 → 峰值出现在不同时刻。
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct SpeechDesireConfig {
    /// 每 tick 基础增长率
    pub base_growth: f64,
    /// 被忽略/用户忙碌时的额外增长（Vivian 越不理越想说话）
    pub ignored_boost: f64,
    /// 用户忙碌时 Nana 的主动退让衰减（负增长）
    pub user_busy_decay: f64,
    /// 触发 greeting 的最低欲望阈值
    pub threshold: f64,
    /// 说话成功后是否归零
    pub reset_on_speak: bool,
    /// 初始/重置后的欲望值（错开两角色到达阈值的时刻）
    pub initial_desire: f64,
}

// ============ 策略 D：发言仲裁 ============

/// 跨角色发言仲裁参数
///
/// priority 越小越优先（同时想说话时 priority 小的先说）。
/// reluctance 是"被对方发言阻塞后"的冷却乘数（×CROSS_ROLE_COOLDOWN_SECS）。
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct ArbitrationConfig {
    /// 优先级（1=最高）
    pub priority: u8,
    /// 被阻塞时的冷却乘数（Vivian 不甘心等得短，Nana 体贴等得长）
    pub reluctance: f64,
    /// 同时产生意图时，低优先级角色的额外延迟秒数
    pub yield_delay_secs: f64,
}

// ============ 策略 E：情绪自动浮动 ============

/// 情绪自动浮动参数（Mood Drift）
///
/// 影响 compute_overall_cooling 中的 emotion_mult，
/// 让两个角色的"冷却曲线"形状不同：
/// Vivian 锯齿形（快速升高→快速冷却→又快速升高），
/// Nana 缓坡形（慢慢暖→慢慢凉），自然错开。
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct MoodDriftConfig {
    /// 静息情绪基线（Vivian 偏中性 0.4, Nana 偏暖 0.6）
    pub base_valence: f64,
    /// 波动幅度（Vivian 大 0.3, Nana 小 0.1）
    pub volatility: f64,
    /// 回正速度（Vivian 慢, Nana 快）
    pub recovery_rate: f64,
    /// 被忽略时烦躁增速（Vivian 高, Nana 低）
    pub irritation_growth: f64,
    /// 开心衰减速度（Vivian 快—傲娇不让自己一直开心, Nana 慢）
    pub joy_decay: f64,
    /// 初始相位偏移（弧度，0~TAU）。错开两角色的情绪周期起点。
    pub initial_phase: f64,
}

// ============ 策略 F：触发类型领地划分 ============

/// 触发类型亲和度乘数
///
/// 乘在 check_trigger 的概率门控上。
/// 主攻类型 >1.0（更容易触发），非主攻类型 <1.0（概率衰减）。
/// Vivian 主攻情绪化/忍不住型，Nana 主攻关怀/规律型。
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct TriggerAffinity {
    pub mood_driven: f64,
    pub icebreaker: f64,
    pub welcome_back: f64,
    pub spontaneous: f64,
    pub hourly_greeting: f64,
    pub idle_greeting: f64,
    pub health_reminder: f64,
    pub window_trigger: f64,
    pub topic_extension: f64,
    pub memory_recall: f64,
    pub teasing_response: f64,
    pub cross_character_reply: f64,
    pub bystander_interjection: f64,
}

impl TriggerAffinity {
    pub fn get(&self, trigger: ProactiveTrigger) -> f64 {
        match trigger {
            ProactiveTrigger::MoodDriven => self.mood_driven,
            ProactiveTrigger::Icebreaker => self.icebreaker,
            ProactiveTrigger::WelcomeBack => self.welcome_back,
            ProactiveTrigger::Spontaneous => self.spontaneous,
            ProactiveTrigger::HourlyGreeting => self.hourly_greeting,
            ProactiveTrigger::IdleGreeting => self.idle_greeting,
            ProactiveTrigger::HealthReminder => self.health_reminder,
            ProactiveTrigger::WindowTrigger => self.window_trigger,
            ProactiveTrigger::TopicExtension => self.topic_extension,
            ProactiveTrigger::MemoryRecall => self.memory_recall,
            ProactiveTrigger::TeasingResponse => self.teasing_response,
            ProactiveTrigger::CrossCharacterReply => self.cross_character_reply,
            ProactiveTrigger::BystanderInterjection => self.bystander_interjection,
            // 日出日落由世界事件直接驱动，不走概率门控，取中性亲和度
            ProactiveTrigger::Sunrise | ProactiveTrigger::Sunset => 1.0,
            // 系统压力 / 主动截屏 / 应用时长 / 深夜未眠 / 音乐切换为事件驱动（tick 专门路径），取中性亲和度
            ProactiveTrigger::SystemPressure
            | ProactiveTrigger::ScreenPeek
            | ProactiveTrigger::AppDuration
            | ProactiveTrigger::LateNight
            | ProactiveTrigger::MusicChanged => 1.0,
            // 工作侧待转达：由工作智能体的事实驱动，不走概率门控，取中性亲和度
            ProactiveTrigger::WorkNotice => 1.0,
        }
    }
}

/// 角色性格对电量/好奇心节律的微调参数
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct TemperamentRhythm {
    pub recharge_per_min: f32,
    pub rest_recharge_per_min: f32,
    pub curiosity_per_min: f32,
    pub chat_drain_mult: f32,
}

impl Default for TemperamentRhythm {
    fn default() -> Self {
        Self {
            recharge_per_min: 0.025,
            rest_recharge_per_min: 0.055,
            curiosity_per_min: 0.012,
            chat_drain_mult: 1.0,
        }
    }
}

// ============ 主结构体 ============

/// 角色行为参数
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct CharacterBehavior {
    /// 主动发话正向反馈：用户回应 → intimacy 增幅
    pub proactive_feedback_positive: f64,
    /// 主动发话负向反馈：冷落 → intimacy 降幅
    pub proactive_feedback_negative: f64,
    /// MoodDriven 触发：需求压力阈值（越高越矜持）
    pub mood_driven_need_threshold: f64,
    /// MoodDriven 触发：孤独感阈值（越高越不轻易示弱）
    pub mood_driven_loneliness_threshold: f64,
    /// 亲密度冷却系数乘数（<1.0 更冷淡，>1.0 更热情）
    pub intimacy_cooldown_multiplier: f64,
    /// 安静模式触发：连续被忽略次数（越大越倔强）
    pub quiet_mode_threshold: u32,
    /// 表情触发冷却秒数（越大越克制）
    pub mood_expression_cooldown_secs: i64,

    // ── 去同步策略参数 ──
    /// 策略 A：tick 相位抖动
    pub tick_jitter: TickJitterConfig,
    /// 策略 B：TimingJudger 权重
    pub timing_weights: TimingWeights,
    /// 策略 B：触发阈值/冷却/概率修正
    pub trigger_modifiers: TriggerModifiers,
    /// 策略 C：说话欲望累积器
    pub speech_desire: SpeechDesireConfig,
    /// 策略 D：发言仲裁
    pub arbitration: ArbitrationConfig,
    /// 策略 E：情绪自动浮动
    pub mood_drift: MoodDriftConfig,
    /// 策略 F：触发类型亲和度
    pub trigger_affinity: TriggerAffinity,
    /// 角色性格对电量/好奇心节律的微调参数
    #[serde(default)]
    pub temperament: TemperamentRhythm,
}

const DEFAULT_BEHAVIOR: &str = include_str!("../prompts/behavior.default.json");

/// 按 char_id 获取角色行为参数：角色包优先，没有包时使用通用出厂参数。
pub fn get_behavior(char_id: &str) -> CharacterBehavior {
    serde_json::from_str(&crate::character_packages::text(char_id, "behavior.json"))
        .or_else(|_| serde_json::from_str(DEFAULT_BEHAVIOR))
        .expect("默认角色行为参数必须是有效 JSON")
}

/// 深度待机阶段（IdleStage::Asleep）播放的动作名：从角色包 `behavior.json` 读取，默认 `"sleep"`。
pub fn idle_asleep_motion(char_id: &str) -> String {
    serde_json::from_str::<serde_json::Value>(&crate::character_packages::text(char_id, "behavior.json"))
        .ok()
        .and_then(|v| v["idle_asleep_motion"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string))
        .unwrap_or_else(|| "sleep".to_string())
}
