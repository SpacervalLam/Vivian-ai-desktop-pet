//! Neuroendocrine & Two-Process Circadian Engine — 模拟生物神经内分泌与双过程睡眠节律层。
//!
//! 理论依据：
//! - **Lövheim Cube (2012) & NEUCOGAR**：血清素 (5-HT) × 多巴胺 (DA) × 去甲肾上腺素 (NE) 三维单胺轴
//! - **Borbély Two-Process Model (1982)**：Process S（腺苷稳态睡眠压）× Process C（褪黑素/皮质醇 24h 昼夜节律）
//! - **HPA 轴与依恋神经调节**：皮质醇 (CORT) 慢衰减应激负荷 ↔ 催产素 (OXT) 依恋与应激缓冲
//! - **Panksepp 原始情感系统 & Damasio 躯体标记**：生物驱力作为认知/行动剪枝器
//! - **Psi / MicroPsi**：激素对认知参数（专注阈值、唤醒增益、深思深度、社交开放度）的连续调制
//!
//! 工程原则：
//! - 所有动力学方程使用闭式指数松弛，任意 `dt`（0.5s 到数小时）无条件数值稳定、无 NaN。
//! - 严禁向聊天 LLM 泄漏原始激素浮点数：对外表达统一经 `describe_interoception` 转译为微妙自然语言体感。

use rand::Rng;
use serde::{Deserialize, Serialize};

use super::appraisal::Appraisal;
use super::emotion::EmotionDeltas;
use super::persona::PersonaProfile;

// ============================================================================
// 时间常数（秒）—— 基于人类神经内分泌动力学量级缩放至桌面陪伴时间尺度
// ============================================================================

/// 去甲肾上腺素半衰期 ~8 分钟（快速警觉/惊起反应）
const HALF_LIFE_NE_SECS: f64 = 8.0 * 60.0;
/// 多巴胺半衰期 ~18 分钟（奖赏预测/新奇探索动力）
const HALF_LIFE_DA_SECS: f64 = 18.0 * 60.0;
/// 褪黑素跟踪节律半衰期 ~35 分钟（平滑响应昼夜相位变化）
const HALF_LIFE_MEL_SECS: f64 = 35.0 * 60.0;
/// 催产素半衰期 ~45 分钟（亲近温情与社交缓冲）
const HALF_LIFE_OXT_SECS: f64 = 45.0 * 60.0;
/// 皮质醇半衰期 ~70 分钟（HPA 轴慢衰减应激惯性）
const HALF_LIFE_CORT_SECS: f64 = 70.0 * 60.0;
/// 血清素半衰期 ~75 分钟（情绪稳定底色与耐心基线）
const HALF_LIFE_5HT_SECS: f64 = 75.0 * 60.0;

/// Borbély Process S：清醒时腺苷累积时间常数（约 16.5 小时趋近饱和）
const ADENOSINE_RISE_TAU_SECS: f64 = 16.5 * 3600.0;
/// Borbély Process S：休息/小憩时腺苷清除时间常数（约 3.2 小时）
const ADENOSINE_CLEAR_TAU_SECS: f64 = 3.2 * 3600.0;
/// 长时间离线（如隔夜睡眠）的腺苷清除时间常数（约 2.6 小时）
const ADENOSINE_OFFLINE_CLEAR_TAU_SECS: f64 = 2.6 * 3600.0;

/// 腺苷稳态上/下渐近线
const ADENOSINE_UPPER_ASYMPTOTE: f64 = 0.95;
const ADENOSINE_LOWER_ASYMPTOTE: f64 = 0.06;

/// 单次在线微扰 dt 封顶（秒），与 HomeostasisEngine 保持一致
const MICRO_NOISE_DT_CAP: f64 = 60.0;

/// 生物睡眠门控阈值（Process S + Process C 综合困意）
pub const SLEEP_GATE_ENTER_THRESHOLD: f64 = 0.58;
/// 退出睡眠/休息的迟滞阈值（避免边界震荡）
pub const SLEEP_GATE_EXIT_THRESHOLD: f64 = 0.35;

fn decay_rate_from_half_life(half_life_secs: f64) -> f64 {
    std::f64::consts::LN_2 / half_life_secs.max(1.0)
}

fn exp_relax(current: f64, target: f64, rate: f64, dt: f64) -> f64 {
    if dt <= 0.0 || !dt.is_finite() {
        return current.clamp(0.0, 1.0);
    }
    let alpha = 1.0 - (-rate * dt).exp();
    (current + (target - current) * alpha).clamp(0.0, 1.0)
}

/// 计算 24 小时环形距离（小时，范围 [0, 12]）
fn circular_hour_distance(a: f64, b: f64) -> f64 {
    let diff = (a - b).rem_euclid(24.0);
    diff.min(24.0 - diff)
}

// ============================================================================
// 个体时型与基线（Chronotype & Set Points）
// ============================================================================

/// 个体昼夜时型参数（早鸟 vs 夜猫子）
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Chronotype {
    /// 相位偏移（小时）：负值偏早睡早起，正值偏夜猫子，范围 [-2.5, 2.5]
    #[serde(default)]
    pub phase_shift_hours: f64,
}

impl Default for Chronotype {
    fn default() -> Self {
        Self {
            phase_shift_hours: 0.0,
        }
    }
}

impl Chronotype {
    /// 从人格画像派生默认时型
    pub fn from_persona(persona: &PersonaProfile) -> Self {
        let t = &persona.traits;
        // 好奇与独立偏高略偏向夜猫；温暖与韧性高更贴近常规作息
        let shift = (t.curiosity - 0.5) * 1.1 + (t.independence - 0.5) * 0.9
            - (t.warmth - 0.6) * 0.4;
        Self {
            phase_shift_hours: shift.clamp(-2.0, 2.0),
        }
    }

    /// 将本地时钟小时（0..24）映射到个体生物钟小时
    pub fn effective_hour(&self, local_hour: f64) -> f64 {
        (local_hour - self.phase_shift_hours).rem_euclid(24.0)
    }

    /// Borbély Process C：褪黑素目标浓度曲线（0.06 ~ 0.90）
    ///
    /// - 深夜 02:45 达峰（~0.88）
    /// - 21:00 后开始 DLMO（暗光褪黑素分泌启动）
    /// - 08:00 ~ 19:30 维持清醒低基线（~0.08）
    pub fn melatonin_target(&self, local_hour: f64) -> f64 {
        let h = self.effective_hour(local_hour);
        let d = circular_hour_distance(h, 2.75);
        let night_wave = (-(d * d) / (2.0 * 3.75 * 3.75)).exp();
        // 午后极轻微的餐后节律低谷（post-lunch dip ~14:00）
        let d_nap = circular_hour_distance(h, 14.2);
        let afternoon_dip = 0.08 * (-(d_nap * d_nap) / (2.0 * 1.4 * 1.4)).exp();
        (0.07 + 0.82 * night_wave + afternoon_dip).clamp(0.05, 0.95)
    }

    /// 皮质醇晨起觉醒反应（CAR, Cortisol Awakening Response）：07:30~09:30 温和提升警觉
    pub fn cortisol_awakening_boost(&self, local_hour: f64) -> f64 {
        let h = self.effective_hour(local_hour);
        let d_morning = circular_hour_distance(h, 8.2);
        let car = 0.11 * (-(d_morning * d_morning) / (2.0 * 2.2 * 2.2)).exp();
        let d_midnight = circular_hour_distance(h, 1.5);
        let night_nadir = -0.05 * (-(d_midnight * d_midnight) / (2.0 * 2.8 * 2.8)).exp();
        car + night_nadir
    }
}

/// 神经内分泌基线（由 PersonaTraits & AttachmentStyle 调制）
#[derive(Debug, Clone, Copy)]
pub struct EndocrineBaselines {
    pub dopamine: f64,
    pub serotonin: f64,
    pub norepinephrine: f64,
    pub cortisol: f64,
    pub oxytocin: f64,
}

impl EndocrineBaselines {
    pub fn from_persona(persona: &PersonaProfile, relationship_trust: f64) -> Self {
        let t = &persona.traits;
        let a = &persona.attachment;
        let trust = relationship_trust.clamp(0.0, 1.0);
        Self {
            dopamine: (0.36 + t.curiosity * 0.16 + t.playfulness * 0.10).clamp(0.25, 0.72),
            serotonin: (0.42 + t.resilience * 0.16 + a.secure * 0.10 - a.anxious * 0.08)
                .clamp(0.30, 0.78),
            norepinephrine: (0.26 + t.sensitivity * 0.10 + t.playfulness * 0.06).clamp(0.18, 0.55),
            cortisol: (0.16 + a.anxious * 0.10 + t.sensitivity * 0.06 - t.resilience * 0.07)
                .clamp(0.08, 0.42),
            oxytocin: (0.30 + t.warmth * 0.16 + a.secure * 0.08 + trust * 0.12 - a.avoidant * 0.08)
                .clamp(0.18, 0.76),
        }
    }
}

// ============================================================================
// 核心数据结构：EndocrineState
// ============================================================================

/// 7 维神经内分泌与双过程睡眠状态（均在 0.0 ~ 1.0）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EndocrineState {
    /// 多巴胺 (DA)：好奇、奖赏预期、探索动力（SEEKING）
    #[serde(default = "default_dopamine")]
    pub dopamine: f64,
    /// 血清素 (5-HT)：情绪稳态、满足感、耐心、专注门控
    #[serde(default = "default_serotonin")]
    pub serotonin: f64,
    /// 去甲肾上腺素 (NE)：警觉度、唤醒增益、突发刺激响应
    #[serde(default = "default_norepinephrine")]
    pub norepinephrine: f64,
    /// 皮质醇 (CORT)：HPA 轴慢衰减应激与过载负荷
    #[serde(default = "default_cortisol")]
    pub cortisol: f64,
    /// 催产素 (OXT)：社交温情、依恋安全感、皮质醇缓冲
    #[serde(default = "default_oxytocin")]
    pub oxytocin: f64,
    /// 褪黑素 (MEL)：Borbély Process C 昼夜睡眠信号
    #[serde(default = "default_melatonin")]
    pub melatonin: f64,
    /// 腺苷 (ADE)：Borbély Process S 清醒累积稳态睡眠压
    #[serde(default = "default_adenosine")]
    pub adenosine: f64,
    /// 个体昼夜时型
    #[serde(default)]
    pub chronotype: Chronotype,
    /// 当前是否处于生理休息/小憩状态（决定 Process S 累积还是清除）
    #[serde(default)]
    pub is_resting: bool,
}

fn default_dopamine() -> f64 { 0.48 }
fn default_serotonin() -> f64 { 0.56 }
fn default_norepinephrine() -> f64 { 0.34 }
fn default_cortisol() -> f64 { 0.20 }
fn default_oxytocin() -> f64 { 0.46 }
fn default_melatonin() -> f64 { 0.12 }
fn default_adenosine() -> f64 { 0.18 }

impl Default for EndocrineState {
    fn default() -> Self {
        Self {
            dopamine: default_dopamine(),
            serotonin: default_serotonin(),
            norepinephrine: default_norepinephrine(),
            cortisol: default_cortisol(),
            oxytocin: default_oxytocin(),
            melatonin: default_melatonin(),
            adenosine: default_adenosine(),
            chronotype: Chronotype::default(),
            is_resting: false,
        }
    }
}

// ============================================================================
// 派生投影：PAD / Panksepp 原始驱力 / MicroPsi 认知调制 / 生物显著性事件
// ============================================================================

/// 连续三维 PAD 情感空间（Pleasure-Arousal-Dominance）
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct PadProjection {
    /// 愉悦度 [-1.0, 1.0]
    pub pleasure: f64,
    /// 唤醒度 [0.0, 1.0]
    pub arousal: f64,
    /// 掌控感/自主感 [0.0, 1.0]
    pub dominance: f64,
}

/// Panksepp 原始情感系统 + 稳态驱力（0.0 ~ 1.0）
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct PrimaryDrives {
    /// 探索/求知/好奇驱动（DA + 温和 NE）
    pub seeking: f64,
    /// 关切/照料/温和友善（OXT + 5-HT）
    pub care: f64,
    /// 轻松玩乐驱动（DA + OXT + 充沛精力）
    pub play: f64,
    /// Borbély 双过程休息与睡眠压（Process S + Process C + 过载皮质醇）
    pub rest_pressure: f64,
    /// 自我保护与退缩（高 CORT / 低 5-HT）
    pub withdrawal: f64,
    /// 温和亲近与自然交流意愿（受困意与应激抑制，绝不强迫互动）
    pub affiliation: f64,
}

/// Psi / MicroPsi 认知调制参数（0.0 ~ 1.0）
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct CognitiveModulation {
    /// 注意唤醒增益（对外部微变化的敏感度）
    pub arousal_gain: f64,
    /// 选择阈值（高则专注稳定，低则容易分神跳念头）
    pub selection_threshold: f64,
    /// System 2 深思与规划意愿
    pub deliberation_depth: f64,
    /// 生物社交开放度（替代旧的伪 `speech_desire` 计数器）
    pub social_openness: f64,
}

/// 生物内稳态跨越显著阈值信号（供 System 1 唤醒 System 2 大脑思考）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BiologicalSignal {
    /// 睡眠压越过睡眠门控，自然产生想歇一会儿/小憩的体感
    SleepGateCrossed,
    /// 休息后腺苷充分清除，自然清醒恢复精力
    RefreshedAwake,
    /// 皮质醇显著升高，需要自我安抚或减负
    StressElevated,
    /// 多巴胺与探索欲走高且精力充沛，想私下翻看感兴趣的东西
    CuriosityPeak,
    /// 催产素温暖感增强且心境安稳
    WarmthSurge,
}

impl BiologicalSignal {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SleepGateCrossed => "sleep_gate_crossed",
            Self::RefreshedAwake => "refreshed_awake",
            Self::StressElevated => "stress_elevated",
            Self::CuriosityPeak => "curiosity_peak",
            Self::WarmthSurge => "warmth_surge",
        }
    }
}

/// 外部或内部事件对神经内分泌系统的刺激类型
#[derive(Debug, Clone)]
pub enum EndocrineStimulus<'a> {
    /// 认知评估事件（Lazarus / OCC → HPA / 单胺通路）
    Appraisal(&'a Appraisal),
    /// 情绪净变化（回馈调节相应神经递质）
    EmotionShift(&'a EmotionDeltas),
    /// 对话轮次（含情绪效价、强度、是否同伴、轻微脑力/社交耗能）
    ConversationTurn {
        valence: f64,
        intensity: f64,
        is_peer: bool,
    },
    /// 物理/桌面触碰交互（pet / fast_drag / double_click 等）
    UserTouch(&'a str),
    /// 感官环境新变化（换歌、天气转折、新发现——仅微调 DA/NE，绝不强推对话）
    SensoryNovelty {
        novelty: f64,
        valence: f64,
        significance: f64,
    },
    /// 自主私下探索获得新知的内在奖赏
    PrivateDiscovery { satisfaction: f64 },
    /// 大脑主动自我调节（深呼吸/放缓节奏/进入休息）
    SelfRegulation { calm: f64, enter_rest: bool },
}

/// 面向前端调试/Inspector 的结构化只读遥测快照
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EndocrineSnapshot {
    pub dopamine: f64,
    pub serotonin: f64,
    pub norepinephrine: f64,
    pub cortisol: f64,
    pub oxytocin: f64,
    pub melatonin: f64,
    pub adenosine: f64,
    pub is_resting: bool,
    pub chronotype_shift_hours: f64,
    pub sleep_pressure: f64,
    pub alertness: f64,
    pub pad: PadProjection,
    pub drives: PrimaryDrives,
    pub modulation: CognitiveModulation,
}

// ============================================================================
// 动力学推进与耦合实现
// ============================================================================

impl EndocrineState {
    /// 用指定人格与当前本地小时初始化合理的生物基线
    pub fn for_persona(persona: &PersonaProfile, relationship_trust: f64, local_hour: f64) -> Self {
        let chronotype = Chronotype::from_persona(persona);
        let base = EndocrineBaselines::from_persona(persona, relationship_trust);
        let melatonin = chronotype.melatonin_target(local_hour);
        let h_eff = chronotype.effective_hour(local_hour);
        // 粗略估算自然清醒小时对应的基础腺苷（早晨低、傍晚渐高）
        let awake_hours = (h_eff - 7.5).rem_euclid(24.0).min(16.0);
        let adenosine = (0.10 + 0.50 * (1.0 - (-awake_hours / 14.0).exp())).clamp(0.10, 0.62);
        Self {
            dopamine: base.dopamine,
            serotonin: base.serotonin,
            norepinephrine: base.norepinephrine,
            cortisol: (base.cortisol + chronotype.cortisol_awakening_boost(local_hour)).clamp(0.05, 0.85),
            oxytocin: base.oxytocin,
            melatonin,
            adenosine,
            chronotype,
            is_resting: false,
        }
    }

    /// 同步时型到人格画像（保持既有激素浓度不突跳）
    pub fn sync_chronotype(&mut self, persona: &PersonaProfile) {
        self.chronotype = Chronotype::from_persona(persona);
    }

    /// Borbély 双过程综合睡眠压（0.0 ~ 1.0）
    ///
    /// Process S (adenosine) 与 Process C (melatonin) 共同决定困倦程度；
    /// 持续高皮质醇造成的心力耗竭也会略微推高休息需要。
    pub fn sleep_pressure(&self) -> f64 {
        let process_s = self.adenosine;
        let process_c = self.melatonin;
        let stress_wear = (self.cortisol - 0.48).max(0.0) * 0.25;
        (0.58 * process_s + 0.42 * process_c + stress_wear).clamp(0.0, 1.0)
    }

    /// 生理警觉/清醒度（0.0 ~ 1.0）
    pub fn alertness(&self) -> f64 {
        let wake_drive = 0.45 * self.norepinephrine + 0.35 * self.dopamine + 0.20 * self.serotonin;
        let sleep_brake = self.sleep_pressure();
        (0.55 + 0.45 * wake_drive - 0.72 * sleep_brake).clamp(0.05, 1.0)
    }

    /// 生物疲劳度（0.0 ~ 100.0），彻底替代旧的反向 `idle_load`
    ///
    /// 真实反映腺苷累积 + 昼夜褪黑素 + 皮质醇慢性损耗。
    pub fn biological_fatigue(&self) -> f64 {
        let sp = self.sleep_pressure();
        let hpa_load = (self.cortisol - 0.28).max(0.0) * 0.25;
        ((sp * 0.88 + hpa_load) * 100.0).clamp(0.0, 100.0)
    }

    /// 是否跨过生理睡眠门控（带迟滞）
    pub fn wants_biological_rest(&self) -> bool {
        let sp = self.sleep_pressure();
        if self.is_resting {
            sp > SLEEP_GATE_EXIT_THRESHOLD
        } else {
            sp >= SLEEP_GATE_ENTER_THRESHOLD
        }
    }

    /// 在线连续 ODE 推进（支持任意正 dt；自动封顶微扰噪声）
    ///
    /// - `exertion`: 当前脑力/社交耗能系数（安静独处 0.75，常规清醒 1.0，聊天专注 1.30）
    /// - `deterministic`: 离线恢复或测试时为 true，禁止注入随机微扰
    pub fn tick(
        &mut self,
        persona: &PersonaProfile,
        relationship_trust: f64,
        local_hour: f64,
        dt: f64,
        exertion: f64,
        deterministic: bool,
    ) {
        if dt <= 0.0 || !dt.is_finite() {
            return;
        }
        let base = EndocrineBaselines::from_persona(persona, relationship_trust);
        let resilience_mult = persona.traits.resilience_multiplier();

        // 1. Borbély Process C：褪黑素跟踪个体昼夜节律目标
        let mel_target = self.chronotype.melatonin_target(local_hour);
        self.melatonin = exp_relax(
            self.melatonin,
            mel_target,
            decay_rate_from_half_life(HALF_LIFE_MEL_SECS),
            dt,
        );

        // 2. Borbély Process S：腺苷清醒累积 / 休息清除
        if self.is_resting {
            let clear_tau = if deterministic && dt > 1800.0 {
                ADENOSINE_OFFLINE_CLEAR_TAU_SECS
            } else {
                ADENOSINE_CLEAR_TAU_SECS
            };
            let rate = 1.0 / clear_tau;
            self.adenosine = exp_relax(self.adenosine, ADENOSINE_LOWER_ASYMPTOTE, rate, dt);
        } else {
            // 高皮质醇/高唤醒会加快脑力能量消耗，安静共处则消耗缓慢
            let neuro_cost = 1.0
                + (self.cortisol - 0.30).max(0.0) * 0.45
                + (self.norepinephrine - 0.50).max(0.0) * 0.25;
            let eff_exertion = (exertion.clamp(0.4, 2.0) * neuro_cost).clamp(0.4, 2.2);
            let rate = eff_exertion / ADENOSINE_RISE_TAU_SECS;
            self.adenosine = exp_relax(self.adenosine, ADENOSINE_UPPER_ASYMPTOTE, rate, dt);
        }

        // 3. 激素交叉调节目标（使用本步初始快照保证对称与无条件稳定）
        let prev_cort = self.cortisol;
        let prev_oxt = self.oxytocin;
        let prev_5ht = self.serotonin;
        let sleep_brake = (self.sleep_pressure() - 0.42).max(0.0);
        let rest_bonus = if self.is_resting { 0.05 } else { 0.0 };

        let car = self.chronotype.cortisol_awakening_boost(local_hour);
        let target_cort = (base.cortisol + car
            - (prev_oxt - 0.45).max(0.0) * 0.22
            - (prev_5ht - 0.55).max(0.0) * 0.10
            - rest_bonus)
            .clamp(0.05, 0.90);

        let target_oxt = (base.oxytocin - (prev_cort - 0.35).max(0.0) * 0.25).clamp(0.08, 0.92);

        let target_5ht = (base.serotonin
            - (prev_cort - 0.25).max(0.0) * 0.30
            + (prev_oxt - 0.45).max(0.0) * 0.10
            - (self.adenosine - 0.65).max(0.0) * 0.12
            + rest_bonus * 0.5)
            .clamp(0.10, 0.92);

        let target_ne = (base.norepinephrine
            + (prev_cort - 0.30).max(0.0) * 0.28
            - sleep_brake * 0.32
            - rest_bonus * 1.4)
            .clamp(0.06, 0.92);

        let target_da = (base.dopamine
            + (prev_5ht - 0.50) * 0.08
            - (prev_cort - 0.45).max(0.0) * 0.18
            - sleep_brake * 0.25
            - rest_bonus * 0.6)
            .clamp(0.10, 0.92);

        // 4. 闭式指数松弛（韧性越高，皮质醇恢复与血清素稳态回归略快）
        self.cortisol = exp_relax(
            self.cortisol,
            target_cort,
            decay_rate_from_half_life(HALF_LIFE_CORT_SECS) * (0.8 + 0.2 * resilience_mult),
            dt,
        );
        self.oxytocin = exp_relax(
            self.oxytocin,
            target_oxt,
            decay_rate_from_half_life(HALF_LIFE_OXT_SECS),
            dt,
        );
        self.serotonin = exp_relax(
            self.serotonin,
            target_5ht,
            decay_rate_from_half_life(HALF_LIFE_5HT_SECS) * (0.85 + 0.15 * resilience_mult),
            dt,
        );
        self.norepinephrine = exp_relax(
            self.norepinephrine,
            target_ne,
            decay_rate_from_half_life(HALF_LIFE_NE_SECS),
            dt,
        );
        self.dopamine = exp_relax(
            self.dopamine,
            target_da,
            decay_rate_from_half_life(HALF_LIFE_DA_SECS),
            dt,
        );

        // 5. 在线极微量生理波动（dt 封顶，保证有机感而不抖动）
        if !deterministic {
            let dt_n = dt.min(MICRO_NOISE_DT_CAP).sqrt();
            let mut rng = rand::rng();
            self.dopamine = (self.dopamine + rng.random_range(-1.0..1.0) * 0.0012 * dt_n).clamp(0.0, 1.0);
            self.norepinephrine = (self.norepinephrine + rng.random_range(-1.0..1.0) * 0.0015 * dt_n).clamp(0.0, 1.0);
            self.serotonin = (self.serotonin + rng.random_range(-1.0..1.0) * 0.0006 * dt_n).clamp(0.0, 1.0);
        }
    }

    /// 离线确定性恢复（离线超过 30 分钟视为自然休息/休眠恢复，清除腺苷并同步当前昼夜节律）
    pub fn tick_offline(
        &mut self,
        persona: &PersonaProfile,
        relationship_trust: f64,
        local_hour: f64,
        offline_secs: f64,
    ) {
        if offline_secs <= 0.0 || !offline_secs.is_finite() {
            return;
        }
        let was_resting = self.is_resting;
        if offline_secs >= 1800.0 {
            self.is_resting = true;
        }
        // 按小时分段推进（最多 12 小时有效恢复），推进沿途昼夜钟表时刻，让跨通路耦合与褪黑素平滑收敛
        let capped = offline_secs.min(12.0 * 3600.0);
        const STEP_SECS: f64 = 3600.0;
        let num_steps = ((capped / STEP_SECS).ceil() as usize).max(1);
        let step_dt = capped / num_steps as f64;
        let start_hour = local_hour - capped / 3600.0;
        for i in 1..=num_steps {
            let h = (start_hour + (i as f64) * (step_dt / 3600.0)).rem_euclid(24.0);
            self.tick(persona, relationship_trust, h, step_dt, 0.7, true);
        }
        // 离线归来后若已充分恢复且当前并非深夜强褪黑素期，则自然醒来
        if offline_secs >= 1800.0 && !was_resting && self.sleep_pressure() < SLEEP_GATE_ENTER_THRESHOLD {
            self.is_resting = false;
        }
    }

    /// 将感官/情绪/互动刺激转译为神经内分泌脉冲（带敏感度调制与单步有界钳位）
    pub fn apply_stimulus(&mut self, stimulus: EndocrineStimulus<'_>, sensitivity: f64) {
        let s = sensitivity.clamp(0.6, 1.4);
        match stimulus {
            EndocrineStimulus::Appraisal(app) => {
                // 威胁与拒绝激活 HPA 轴（皮质醇 + 去甲肾上腺素）并短暂压低催产素/血清素
                let threat_load = (app.threat * 0.65 + app.rejection * 0.55) * app.significance.max(0.25);
                if threat_load > 0.05 {
                    self.cortisol = (self.cortisol + (threat_load * 0.22 * s).min(0.26)).clamp(0.0, 1.0);
                    self.norepinephrine = (self.norepinephrine + (threat_load * 0.22 * s).min(0.26)).clamp(0.0, 1.0);
                    self.oxytocin = (self.oxytocin - (app.rejection * 0.08 * s).min(0.14)).clamp(0.0, 1.0);
                    self.serotonin = (self.serotonin - (threat_load * 0.06 * s).min(0.10)).clamp(0.0, 1.0);
                }
                // 新奇感与掌控感提升多巴胺与轻微警觉
                if app.novelty > 0.2 {
                    let da_boost = (app.novelty - 0.2) * (0.5 + 0.5 * app.control) * 0.14 * s;
                    self.dopamine = (self.dopamine + da_boost.min(0.18)).clamp(0.0, 1.0);
                    self.norepinephrine = (self.norepinephrine + ((app.novelty - 0.2) * 0.08 * s).min(0.12)).clamp(0.0, 1.0);
                }
                // 公平且高掌控感的正向事件稳定血清素
                if app.fairness > 0.6 && app.control > 0.55 && threat_load < 0.15 {
                    self.serotonin = (self.serotonin + 0.04 * s).clamp(0.0, 1.0);
                }
            }
            EndocrineStimulus::EmotionShift(delta) => {
                // 喜悦/好奇 → 多巴胺；亲近 → 催产素 + 缓冲皮质醇；焦虑/愤怒 → 皮质醇 + 去甲肾上腺素
                let da = (delta.joy * 0.35 + delta.curiosity * 0.45 - delta.sadness * 0.20) * s;
                let oxt = (delta.closeness * 0.45 - delta.anger * 0.25 - delta.loneliness * 0.15) * s;
                let cort = ((delta.fear.max(0.0) * 0.40
                    + delta.anger.max(0.0) * 0.35
                    + delta.sadness.max(0.0) * 0.20)
                    - (delta.joy.max(0.0) * 0.12 + delta.closeness.max(0.0) * 0.18))
                    * s;
                let ne = (delta.fear.max(0.0) * 0.40
                    + delta.anger.max(0.0) * 0.35
                    + delta.curiosity.max(0.0) * 0.20
                    + delta.joy.max(0.0) * 0.12)
                    * s;
                let ht = (delta.joy * 0.20 + delta.closeness * 0.15 - delta.sadness * 0.25 - delta.anger * 0.20) * s;

                self.dopamine = (self.dopamine + da.clamp(-0.14, 0.16)).clamp(0.0, 1.0);
                self.oxytocin = (self.oxytocin + oxt.clamp(-0.14, 0.16)).clamp(0.0, 1.0);
                self.cortisol = (self.cortisol + cort.clamp(-0.12, 0.18)).clamp(0.0, 1.0);
                self.norepinephrine = (self.norepinephrine + ne.clamp(-0.14, 0.20)).clamp(0.0, 1.0);
                self.serotonin = (self.serotonin + ht.clamp(-0.10, 0.12)).clamp(0.0, 1.0);
            }
            EndocrineStimulus::ConversationTurn {
                valence,
                intensity,
                is_peer,
            } => {
                let scale = if is_peer { 0.65 } else { 1.0 };
                let mag = intensity.clamp(0.1, 1.0) * scale;
                // 对话本身消耗少量认知/社交能量（缓慢增加腺苷，绝不是重置疲劳！）
                self.adenosine = (self.adenosine + 0.008 * mag).clamp(0.0, 1.0);
                if valence >= 0.0 {
                    let v = valence.min(1.0) * mag;
                    self.oxytocin = (self.oxytocin + 0.06 * v * s).clamp(0.0, 1.0);
                    self.dopamine = (self.dopamine + 0.05 * v * s).clamp(0.0, 1.0);
                    self.serotonin = (self.serotonin + 0.025 * v * s).clamp(0.0, 1.0);
                    self.cortisol = (self.cortisol - 0.03 * v).clamp(0.0, 1.0);
                } else {
                    let v = (-valence).min(1.0) * mag;
                    self.cortisol = (self.cortisol + 0.07 * v * s).clamp(0.0, 1.0);
                    self.norepinephrine = (self.norepinephrine + 0.08 * v * s).clamp(0.0, 1.0);
                    self.serotonin = (self.serotonin - 0.03 * v * s).clamp(0.0, 1.0);
                    // 紧张/冲突对话消耗更多精力
                    self.adenosine = (self.adenosine + 0.010 * v).clamp(0.0, 1.0);
                }
            }
            EndocrineStimulus::UserTouch(interaction) => match interaction {
                "pet" => {
                    // 温柔抚摸：催产素上升、皮质醇下降、血清素温和提升
                    self.oxytocin = (self.oxytocin + 0.09 * s).clamp(0.0, 1.0);
                    self.cortisol = (self.cortisol - 0.06 * s).clamp(0.0, 1.0);
                    self.serotonin = (self.serotonin + 0.04 * s).clamp(0.0, 1.0);
                    self.dopamine = (self.dopamine + 0.03 * s).clamp(0.0, 1.0);
                }
                "double_click" | "fast_click" => {
                    self.norepinephrine = (self.norepinephrine + 0.07 * s).clamp(0.0, 1.0);
                    self.dopamine = (self.dopamine + 0.05 * s).clamp(0.0, 1.0);
                }
                "fast_drag" => {
                    // 快速甩动：警觉与轻微应激
                    self.norepinephrine = (self.norepinephrine + 0.11 * s).clamp(0.0, 1.0);
                    self.cortisol = (self.cortisol + 0.05 * s).clamp(0.0, 1.0);
                }
                "single_click" | "long_press" => {
                    self.dopamine = (self.dopamine + 0.03 * s).clamp(0.0, 1.0);
                    self.norepinephrine = (self.norepinephrine + 0.03 * s).clamp(0.0, 1.0);
                }
                "drag_end" => {
                    self.norepinephrine = (self.norepinephrine - 0.03).clamp(0.0, 1.0);
                }
                _ => {}
            },
            EndocrineStimulus::SensoryNovelty {
                novelty,
                valence,
                significance,
            } => {
                let sig = significance.clamp(0.0, 1.0);
                let nov = novelty.clamp(0.0, 1.0);
                self.dopamine = (self.dopamine + 0.06 * nov * sig * s).clamp(0.0, 1.0);
                self.norepinephrine = (self.norepinephrine + 0.05 * nov * sig * s).clamp(0.0, 1.0);
                if valence > 0.1 {
                    self.serotonin = (self.serotonin + 0.025 * valence.min(1.0) * sig).clamp(0.0, 1.0);
                } else if valence < -0.1 {
                    self.cortisol = (self.cortisol + 0.04 * (-valence).min(1.0) * sig * s).clamp(0.0, 1.0);
                }
            }
            EndocrineStimulus::PrivateDiscovery { satisfaction } => {
                let sat = satisfaction.clamp(0.0, 1.0);
                // 自己探索学到有趣内容 → 内在多巴胺与血清素满足，不依赖用户反馈！
                self.dopamine = (self.dopamine + 0.08 * sat * s).clamp(0.0, 1.0);
                self.serotonin = (self.serotonin + 0.05 * sat).clamp(0.0, 1.0);
                self.cortisol = (self.cortisol - 0.02 * sat).clamp(0.0, 1.0);
                self.adenosine = (self.adenosine + 0.012 * sat).clamp(0.0, 1.0);
            }
            EndocrineStimulus::SelfRegulation { calm, enter_rest } => {
                let c = calm.clamp(0.0, 1.0);
                self.cortisol = (self.cortisol - 0.07 * c).clamp(0.0, 1.0);
                self.norepinephrine = (self.norepinephrine - 0.08 * c).clamp(0.0, 1.0);
                self.serotonin = (self.serotonin + 0.04 * c).clamp(0.0, 1.0);
                if enter_rest {
                    self.is_resting = true;
                }
            }
        }
    }

    /// 投影到连续 PAD 三维空间（Lövheim / Mehrabian 融合映射）
    pub fn pad(&self, persona: &PersonaProfile) -> PadProjection {
        let pleasure = ((self.serotonin - 0.45) * 0.85
            + (self.dopamine - 0.45) * 0.65
            + (self.oxytocin - 0.40) * 0.55
            - (self.cortisol - 0.22) * 1.15
            - (self.sleep_pressure() - 0.60).max(0.0) * 0.45)
            .clamp(-1.0, 1.0);

        let arousal = (0.45 * self.norepinephrine
            + 0.30 * self.dopamine
            + 0.25 * self.cortisol
            - 0.35 * self.melatonin
            - 0.28 * self.adenosine
            + 0.15)
            .clamp(0.0, 1.0);

        let dominance = (0.42 * self.serotonin
            + 0.26 * self.dopamine
            + 0.20 * persona.traits.independence
            - 0.42 * self.cortisol
            - 0.18 * (self.sleep_pressure() - 0.50).max(0.0)
            + 0.18)
            .clamp(0.0, 1.0);

        PadProjection {
            pleasure,
            arousal,
            dominance,
        }
    }

    /// 投影到 Panksepp 原始情感系统 + Borbély 休息压
    pub fn primary_drives(&self) -> PrimaryDrives {
        let rest_pressure = self.sleep_pressure();
        let energy_factor = (1.0 - rest_pressure * 0.75).clamp(0.15, 1.0);

        let seeking = ((0.55 * self.dopamine + 0.25 * self.norepinephrine * (1.0 - self.cortisol * 0.7)
            + 0.20 * self.serotonin)
            * energy_factor)
            .clamp(0.0, 1.0);

        let care = (0.58 * self.oxytocin + 0.32 * self.serotonin - 0.35 * self.cortisol)
            .clamp(0.0, 1.0);

        let play = ((0.48 * self.dopamine + 0.32 * self.oxytocin + 0.20 * self.norepinephrine)
            * energy_factor
            - 0.45 * self.cortisol)
            .clamp(0.0, 1.0);

        let withdrawal = (0.58 * self.cortisol
            + 0.24 * (1.0 - self.serotonin)
            + 0.18 * (1.0 - self.oxytocin))
            .clamp(0.0, 1.0);

        let affiliation = ((0.48 * self.oxytocin + 0.27 * self.dopamine + 0.25 * self.serotonin)
            * energy_factor
            - 0.40 * self.cortisol)
            .clamp(0.0, 1.0);

        PrimaryDrives {
            seeking,
            care,
            play,
            rest_pressure,
            withdrawal,
            affiliation,
        }
    }

    /// 投影到 Psi / MicroPsi 认知调制参数
    pub fn cognitive_modulation(&self, persona: &PersonaProfile, social_battery: f32) -> CognitiveModulation {
        let drives = self.primary_drives();
        let battery = (social_battery as f64).clamp(0.0, 1.0);

        let arousal_gain = (0.55 * self.norepinephrine + 0.30 * self.dopamine
            - 0.35 * self.melatonin
            + 0.15)
            .clamp(0.10, 1.0);

        // 血清素稳住选择阈值；皮质醇和过度困倦降低专注稳定性
        let selection_threshold = (0.55 * self.serotonin
            + 0.25 * (1.0 - (self.norepinephrine - 0.45).abs())
            - 0.35 * self.cortisol
            - 0.30 * self.adenosine
            + 0.15)
            .clamp(0.10, 1.0);

        // 适度清醒 + 血清素/多巴胺充足 → 适合深思与规划；过困或过度惊恐时下降
        let deliberation_depth = (0.40 * self.serotonin
            + 0.35 * self.dopamine
            + 0.25 * (1.0 - drives.rest_pressure)
            - 0.30 * (self.cortisol - 0.45).max(0.0))
            .clamp(0.10, 1.0);

        // 生物社交开放度：催产素 + 血清素 + 社交电量 + 人格社交倾向，被困意与皮质醇自然抑制
        let persona_soc = 0.72 + persona.traits.sociability * 0.35 - persona.traits.independence * 0.12;
        let rest_gate = if self.is_resting {
            0.25
        } else {
            (1.0 - (drives.rest_pressure - 0.45).max(0.0) * 1.15).clamp(0.15, 1.0)
        };
        let stress_gate = (1.0 - (self.cortisol - 0.40).max(0.0) * 1.10).clamp(0.20, 1.0);
        let social_openness =
            (drives.affiliation * 0.65 + battery * 0.35) * persona_soc * rest_gate * stress_gate;

        CognitiveModulation {
            arousal_gain,
            selection_threshold,
            deliberation_depth,
            social_openness: social_openness.clamp(0.0, 1.0),
        }
    }

    /// 激素对情绪稳态目标（set_points）的温和生理漂移
    ///
    /// 让激素真正充当情绪的"慢底色与惯性滤波器"，而不是两张互不相干的表。
    pub fn emotion_set_point_deltas(&self) -> EmotionDeltas {
        let sp = self.sleep_pressure();
        EmotionDeltas {
            joy: ((self.dopamine - 0.48) * 0.14 + (self.serotonin - 0.55) * 0.10
                - (self.cortisol - 0.25).max(0.0) * 0.14
                - (sp - 0.55).max(0.0) * 0.12)
                .clamp(-0.16, 0.16),
            sadness: ((self.cortisol - 0.35).max(0.0) * 0.10
                + (0.42 - self.serotonin).max(0.0) * 0.14)
                .clamp(0.0, 0.16),
            anger: ((self.cortisol - 0.40).max(0.0) * 0.10
                + (self.norepinephrine - 0.55).max(0.0) * 0.08
                - (self.serotonin - 0.55).max(0.0) * 0.08)
                .clamp(-0.08, 0.14),
            fear: ((self.cortisol - 0.30).max(0.0) * 0.14
                + (self.norepinephrine - 0.55).max(0.0) * 0.10
                - (self.oxytocin - 0.50).max(0.0) * 0.08)
                .clamp(-0.08, 0.16),
            closeness: ((self.oxytocin - 0.45) * 0.18 - (self.cortisol - 0.40).max(0.0) * 0.10)
                .clamp(-0.14, 0.16),
            loneliness: ((0.35 - self.oxytocin).max(0.0) * 0.10
                + (sp - 0.65).max(0.0) * 0.04)
                .clamp(-0.06, 0.12),
            curiosity: ((self.dopamine - 0.48) * 0.20 - (sp - 0.55).max(0.0) * 0.16
                - (self.cortisol - 0.45).max(0.0) * 0.10)
                .clamp(-0.18, 0.18),
        }
    }

    /// 情绪恢复速度的激素惯性乘数（血清素+催产素高则平复快；高皮质醇/困倦则余韵更久）
    pub fn emotional_recovery_multiplier(&self) -> f64 {
        let mult = 1.0
            + (self.serotonin - 0.55) * 0.35
            + (self.oxytocin - 0.45) * 0.20
            - (self.cortisol - 0.25).max(0.0) * 0.55
            - (self.sleep_pressure() - 0.55).max(0.0) * 0.25;
        mult.clamp(0.45, 1.45)
    }

    /// 检测从上一状态到当前状态是否跨越了值得唤醒 System 2 大脑的生理阈值
    pub fn detect_biological_signal(&self, prev: &Self) -> Option<BiologicalSignal> {
        let prev_sp = prev.sleep_pressure();
        let curr_sp = self.sleep_pressure();
        if !self.is_resting && prev_sp < SLEEP_GATE_ENTER_THRESHOLD && curr_sp >= SLEEP_GATE_ENTER_THRESHOLD {
            return Some(BiologicalSignal::SleepGateCrossed);
        }
        if prev.is_resting && prev_sp > SLEEP_GATE_EXIT_THRESHOLD && curr_sp <= SLEEP_GATE_EXIT_THRESHOLD {
            return Some(BiologicalSignal::RefreshedAwake);
        }
        if prev.cortisol < 0.58 && self.cortisol >= 0.58 {
            return Some(BiologicalSignal::StressElevated);
        }
        let prev_seek = prev.primary_drives().seeking;
        let curr_seek = self.primary_drives().seeking;
        if !self.is_resting && prev_seek < 0.68 && curr_seek >= 0.68 && curr_sp < 0.48 {
            return Some(BiologicalSignal::CuriosityPeak);
        }
        if prev.oxytocin < 0.68 && self.oxytocin >= 0.68 && self.cortisol < 0.35 {
            return Some(BiologicalSignal::WarmthSurge);
        }
        None
    }

    /// 将当前生物内分泌状态转译为微妙的自然语言躯体/内感受描述（严禁输出任何原始数值或激素名）
    pub fn describe_interoception(&self, persona: &PersonaProfile, social_battery: f32, lang: &str) -> String {
        let lang = crate::pipeline::prompt_modules::normalize_lang(lang);
        let sp = self.sleep_pressure();
        let drives = self.primary_drives();
        let mod_p = self.cognitive_modulation(persona, social_battery);

        let wake_phrase = if self.is_resting {
            match lang {
                "en" => "resting quietly and letting your mind recharge",
                "ja" => "静かに休んで頭を休めているところ",
                _ => "正安静歇着、让思绪慢慢放空回血",
            }
        } else if sp >= 0.66 {
            match lang {
                "en" => "eyes feeling heavy and genuinely ready to rest",
                "ja" => "まぶたが重く、そろそろひと休みしたい感覚",
                _ => "眼皮有些发沉，身体和脑子都实实在在想歇一会儿",
            }
        } else if sp >= 0.50 {
            match lang {
                "en" => "a little drowsy and slower-paced",
                "ja" => "少し眠気があって、ペースが落ちている",
                _ => "略有一点困意，节奏慢了下来",
            }
        } else if self.alertness() >= 0.72 {
            match lang {
                "en" => "clear-headed and awake",
                "ja" => "頭がすっきりして目が冴えている",
                _ => "头脑清亮，精神挺足",
            }
        } else {
            match lang {
                "en" => "steady and unhurried",
                "ja" => "落ち着いた普段どおりの調子",
                _ => "精力平稳，不紧不慢",
            }
        };

        let tone_phrase = if self.cortisol >= 0.55 {
            match lang {
                "en" => "a bit tense inside and inclined to keep things gentle",
                "ja" => "少し気が張っていて、穏やかに過ごしたい気分",
                _ => "心里略有点紧绷，不太想应付太闹腾的事",
            }
        } else if drives.seeking >= 0.62 && sp < 0.50 {
            match lang {
                "en" => "carrying a light spark of curiosity",
                "ja" => "ちょっとした好奇心が湧いている",
                _ => "带着一点想翻看或琢磨新东西的兴致",
            }
        } else if self.oxytocin >= 0.62 && self.cortisol < 0.35 {
            match lang {
                "en" => "feeling quietly warm and at ease",
                "ja" => "じんわり温かくて安心した気持ち",
                _ => "心里暖融融的，挺安心自在",
            }
        } else if self.serotonin >= 0.60 {
            match lang {
                "en" => "calm and grounded",
                "ja" => "穏やかで地に足がついている",
                _ => "心境安稳平和",
            }
        } else {
            match lang {
                "en" => "mild and quiet inside",
                "ja" => "静かで控えめな内面",
                _ => "内心淡淡的、比较安静",
            }
        };

        let social_phrase = if mod_p.social_openness < 0.28 {
            match lang {
                "en" => "happy staying in your own quiet space unless something really matters",
                "ja" => "よほどのことがない限り、自分の静かな時間に浸っていたい",
                _ => "更享受安安静静待着，没什么要紧事不必勉强开口",
            }
        } else if mod_p.social_openness >= 0.60 {
            match lang {
                "en" => "comfortable chatting if a genuine thought comes up, or staying quiet otherwise",
                "ja" => "自然な話題があれば話してもいいし、なければ黙っていても心地いい",
                _ => "有自然想聊的点可以随口说两句，没有也完全自在",
            }
        } else {
            match lang {
                "en" => "relaxed simply coexisting without any rush to speak",
                "ja" => "急いで話しかけず、そばにいるだけで自然な感覚",
                _ => "安安静静在旁边待着就很自然，不急着找话题",
            }
        };

        match lang {
            "en" => format!("You feel {wake_phrase}; {tone_phrase}; {social_phrase}."),
            "ja" => format!("今の体感は{wake_phrase}。{tone_phrase}で、{social_phrase}。"),
            _ => format!("此刻体感：{wake_phrase}；{tone_phrase}；{social_phrase}。"),
        }
    }

    /// 构造供 Inspector / API 使用的只读遥测快照
    pub fn snapshot(&self, persona: &PersonaProfile, social_battery: f32) -> EndocrineSnapshot {
        EndocrineSnapshot {
            dopamine: self.dopamine,
            serotonin: self.serotonin,
            norepinephrine: self.norepinephrine,
            cortisol: self.cortisol,
            oxytocin: self.oxytocin,
            melatonin: self.melatonin,
            adenosine: self.adenosine,
            is_resting: self.is_resting,
            chronotype_shift_hours: self.chronotype.phase_shift_hours,
            sleep_pressure: self.sleep_pressure(),
            alertness: self.alertness(),
            pad: self.pad(persona),
            drives: self.primary_drives(),
            modulation: self.cognitive_modulation(persona, social_battery),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn borbely_process_s_builds_while_awake_and_clears_while_resting() {
        let persona = PersonaProfile::default();
        let mut endo = EndocrineState::for_persona(&persona, 0.5, 9.0);
        let morning_ade = endo.adenosine;

        // 清醒 6 小时（上午 9 点 -> 下午 3 点），腺苷单调累积
        for step in 0..6 {
            endo.tick(&persona, 0.5, 9.0 + step as f64, 3600.0, 1.0, true);
        }
        assert!(
            endo.adenosine > morning_ade + 0.15,
            "awake adenosine should build up: {morning_ade} -> {}",
            endo.adenosine
        );
        let tired_ade = endo.adenosine;

        // 休息 2 小时，腺苷显著清除
        endo.is_resting = true;
        endo.tick(&persona, 0.5, 16.0, 7200.0, 0.5, true);
        assert!(
            endo.adenosine < tired_ade - 0.10,
            "resting should clear adenosine: {tired_ade} -> {}",
            endo.adenosine
        );
    }

    #[test]
    fn borbely_24h_circadian_melatonin_peaks_at_night_and_low_at_noon() {
        let chrono = Chronotype::default();
        let noon = chrono.melatonin_target(12.0);
        let evening = chrono.melatonin_target(22.0);
        let deep_night = chrono.melatonin_target(2.5);
        assert!(noon < 0.15, "noon melatonin should be low: {noon}");
        assert!(evening > noon + 0.15, "evening melatonin should rise: {evening}");
        assert!(deep_night > 0.75, "deep night melatonin should peak: {deep_night}");
    }

    #[test]
    fn cortisol_oxytocin_crosstalk_and_touch_buffering() {
        let persona = PersonaProfile::default();
        let mut endo = EndocrineState::for_persona(&persona, 0.5, 14.0);
        // 遭遇威胁/拒绝 → 皮质醇升高
        endo.apply_stimulus(
            EndocrineStimulus::Appraisal(&Appraisal {
                threat: 0.85,
                rejection: 0.7,
                significance: 0.9,
                ..Default::default()
            }),
            1.0,
        );
        let stressed_cort = endo.cortisol;
        let stressed_openness = endo.cognitive_modulation(&persona, 0.8).social_openness;
        assert!(stressed_cort > 0.35);

        // 温柔抚摸 → 催产素上升并缓冲皮质醇
        endo.apply_stimulus(EndocrineStimulus::UserTouch("pet"), 1.0);
        assert!(endo.cortisol < stressed_cort);
        assert!(endo.oxytocin > 0.50);

        // 应激期间社交开放度低于平静时期
        let calm = EndocrineState::for_persona(&persona, 0.5, 14.0);
        assert!(stressed_openness < calm.cognitive_modulation(&persona, 0.8).social_openness);
    }

    #[test]
    fn offline_sleep_restores_energy_instead_of_increasing_fatigue() {
        let persona = PersonaProfile::default();
        let mut endo = EndocrineState::for_persona(&persona, 0.5, 23.5);
        endo.adenosine = 0.78;
        endo.cortisol = 0.55;
        let fatigued_before = endo.biological_fatigue();

        // 离线 8 小时后清晨醒来（08:00）
        endo.tick_offline(&persona, 0.5, 8.0, 8.0 * 3600.0);
        let fatigued_after = endo.biological_fatigue();
        assert!(
            fatigued_after < fatigued_before - 35.0,
            "8h offline rest should dramatically restore energy: {fatigued_before} -> {fatigued_after}"
        );
        assert!(!endo.is_resting, "should wake refreshed at 08:00");
    }

    #[test]
    fn interoception_never_leaks_raw_numbers_or_hormone_jargon() {
        let persona = PersonaProfile::default();
        let endo = EndocrineState::for_persona(&persona, 0.6, 23.0);
        for lang in ["zh", "en", "ja"] {
            let text = endo.describe_interoception(&persona, 0.7, lang);
            assert!(!text.is_empty());
            for forbidden in ["dopamine", "serotonin", "cortisol", "adenosine", "melatonin", "0."] {
                assert!(
                    !text.to_lowercase().contains(forbidden),
                    "interoception leaked internal token `{forbidden}` in `{lang}`: {text}"
                );
            }
        }
    }

    #[test]
    fn personality_differentiates_chronotype_and_endocrine_baselines() {
        let curious_indep = PersonaProfile::from_expression(0.3, 0.1, 0.4, 0.5, 0.3, 0.95);
        let warm_clingy = PersonaProfile::from_expression(0.1, 0.9, 0.8, 0.2, 0.95, 0.4);
        let b1 = EndocrineBaselines::from_persona(&curious_indep, 0.5);
        let b2 = EndocrineBaselines::from_persona(&warm_clingy, 0.5);
        assert!(b1.dopamine > b2.dopamine - 0.05);
        assert!(b2.oxytocin > b1.oxytocin);
        assert!(
            Chronotype::from_persona(&curious_indep).phase_shift_hours
                > Chronotype::from_persona(&warm_clingy).phase_shift_hours
        );
    }
}
