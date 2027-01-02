//! 用户注意力态势 —— 把「前台应用驻留 + 切换频率 + 键鼠活跃度」融合成桌宠可消费的线索。
//!
//! 巡游、贴边、倚靠都受这一层调制：同一套概率，在用户打游戏和赶工时给出不同结果。
//! 本模块负责识别用户此刻是"深度专注"、"普通工作"、"休闲"，还是"不在"。
//!
//! 信号全部本地可得，且都是**开放信息**：
//! - 前台窗口的进程名与标题（已由 `WorldStateProvider` 的事件流提供）；
//! - 系统键鼠空闲秒数（`GetLastInputInfo`），按 2 秒采样折算成"有输入的时间占比"；
//! - 应用投入度由 `app_semantics` 给出（规则 + LLM 冷启动标注，见该模块）。
//!
//! 输出不是给用户看的文字，而是给行为层的一组系数（`PetCue`）：多安静、多倾向贴边、
//! 还允不允许做小动作、倚靠能停多久、下一趟巡游隔多远。融合本身是确定性的纯规则，
//! 带迟滞，避免用户在"专注/分心"边界上来回抖动时桌宠也跟着抽搐。
//!
//! 注意：这里不读取按键内容、不截图、不记录具体操作，只保留"这段时间里有没有输入"。

use std::collections::VecDeque;
use std::sync::Arc;

use parking_lot::Mutex;
use serde::Serialize;

use crate::world::app_semantics::{AppSemantics, Engagement};

/// 统计窗口：10 分钟。足够看出"这一段时间在做什么"，又不至于把上午的工作算进午休。
pub const WINDOW_MS: i64 = 10 * 60_000;
/// 输入活跃度的滑动窗口。
const INPUT_WINDOW_MS: i64 = 180_000;
/// 采样周期，与 `WorldStateProvider` 的空闲采样循环保持一致。
const BUCKET_MS: i64 = 2_000;
/// 采样时把"距上次输入 < 2.5s"记为这一格有输入。
const ACTIVE_IDLE_SECS: f64 = 2.5;
/// 超过这个空闲时长视为用户离开。
pub(super) const AWAY_IDLE_SECS: f64 = 90.0;
/// 深度专注要求当前窗口已经连续驻留的时长。
const DEEP_FOCUS_DWELL_MS: i64 = 5 * 60_000;
/// 深度专注要求的有输入时间占比。
const DEEP_FOCUS_INPUT_RATIO: f32 = 0.55;
/// 深度专注要求的工作类投入占比。
const DEEP_FOCUS_WORK_SHARE: f32 = 0.60;
/// 深度专注允许的上下文切换频率（次/分钟）。
const DEEP_FOCUS_SWITCH_PER_MIN: f32 = 2.5;
/// 普通工作要求的工作类投入占比与输入占比。
const WORK_SHARE: f32 = 0.50;
const WORK_INPUT_RATIO: f32 = 0.25;
/// 休闲/影音占比达到这个值就按"娱乐中"处理。
const LEISURE_SHARE: f32 = 0.50;
/// 线索缓存时长：前端轮询比这更密时直接复用上一次融合结果。
const CUE_TTL_MS: i64 = 5_000;
/// 姿态迟滞：目标姿态需要持续这么久才真正切换，避免边界抖动。
const STABLE_DEEP_FOCUS_MS: i64 = 90_000;
const STABLE_WORKING_MS: i64 = 60_000;
const STABLE_CASUAL_MS: i64 = 45_000;
const STABLE_AWAY_MS: i64 = 20_000;
const MAX_VISITS: usize = 256;
pub(super) const CONTACT_PAUSE_SECS: f64 = 12.0;
const CONTACT_FRESH_SECS: f64 = 45.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ContactWindow {
    Quiet,
    FreshOnly,
    Open,
}

impl ContactWindow {
    pub(crate) fn allows_fresh(self, age: f64) -> bool {
        match self {
            Self::Quiet => false,
            Self::FreshOnly => (0.0..=CONTACT_FRESH_SECS).contains(&age),
            Self::Open => true,
        }
    }
}

fn contact_window(cue: &PetCue, foreground_meeting: bool, idle: Option<f64>, away_threshold: f64) -> ContactWindow {
    if foreground_meeting || idle.map_or(cue.posture == Posture::Away, |seconds| seconds > away_threshold) {
        return ContactWindow::Quiet;
    }
    if cue.confidence >= 0.4 && matches!(cue.posture, Posture::Working | Posture::DeepFocus) {
        return if idle.is_some_and(|seconds| seconds >= CONTACT_PAUSE_SECS) {
            ContactWindow::FreshOnly
        } else {
            ContactWindow::Quiet
        };
    }
    ContactWindow::Open
}

/// 桌宠的社交姿态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Posture {
    /// 深度专注：贴边、倚靠、几乎不发声、不做花哨动作。
    DeepFocus,
    /// 普通工作：偏向贴边，允许少量小动作。
    Working,
    /// 休闲：正常巡游与互动。
    Casual,
    /// 用户不在：可以自由探索，但不会表演给谁看。
    Away,
}

/// 给行为层的融合线索。字段全部归一化，前端只负责把它翻译成概率与时长。
#[derive(Debug, Clone, Serialize)]
pub struct PetCue {
    /// 当前姿态。
    pub posture: Posture,
    /// 当前是否在会议中。会议不一定有高强度输入（听会时几乎不动键盘），
    /// 但永远不该被打扰，所以单独给一个明确标记。
    pub meeting: bool,
    /// 需要多安静（0..1）。越高越不该走动、不该弹气泡。
    pub quiet: f32,
    /// 贴边/倚靠偏好（0..1）。
    pub edge_bias: f32,
    /// 到达后做小动作的许可（0..1）。0 = 只走路和倚靠。
    pub gesture_scale: f32,
    /// 倚靠时长倍率（0.5..3）。
    pub lean_scale: f32,
    /// 巡游间隔倍率（0.5..3）。越大越少动。
    pub cadence_scale: f32,
    /// 线索置信度（0..1）。信号不足时前端应退回默认节奏。
    pub confidence: f32,
    /// 人类可读的一句话，用于调试面板/日志，不进入对话。
    pub summary: String,
    /// 融合时间（Unix 毫秒）。
    pub updated_at: i64,
}

impl PetCue {
    fn neutral(now_ms: i64) -> Self {
        Self {
            posture: Posture::Casual,
            meeting: false,
            quiet: 0.20,
            edge_bias: 0.32,
            gesture_scale: 1.0,
            lean_scale: 1.0,
            cadence_scale: 0.95,
            confidence: 0.0,
            summary: String::new(),
            updated_at: now_ms,
        }
    }
}

#[derive(Debug, Clone)]
struct Visit {
    at_ms: i64,
    process: String,
    title: String,
    engagement: Engagement,
}

#[derive(Debug)]
struct Inner {
    visits: VecDeque<Visit>,
    /// 每格代表一个采样周期：`Some(true)` 有输入 / `Some(false)` 没输入 / `None` 未知。
    buckets: VecDeque<(i64, Option<bool>)>,
    last_input_at_ms: Option<i64>,
    idle_secs: Option<f64>,
    contact_idle_sample: Option<(i64, f64)>,
    posture: Posture,
    candidate: Option<(Posture, i64)>,
    cue: PetCue,
    computed_at: i64,
}

impl Inner {
    fn new(now_ms: i64) -> Self {
        Self {
            visits: VecDeque::new(),
            buckets: VecDeque::new(),
            last_input_at_ms: None,
            idle_secs: None,
            contact_idle_sample: None,
            posture: Posture::Casual,
            candidate: None,
            cue: PetCue::neutral(now_ms),
            computed_at: 0,
        }
    }
}

/// 用户注意力追踪器。挂在全局 `WorldStateProvider` 上，跨角色共享一份。
pub struct AttentionTracker {
    inner: Mutex<Inner>,
    semantics: Arc<AppSemantics>,
}

impl AttentionTracker {
    pub fn new(semantics: Arc<AppSemantics>) -> Self {
        Self {
            inner: Mutex::new(Inner::new(now_ms())),
            semantics,
        }
    }

    /// 注入模型路由：只用于「没见过的应用」的一次性语义标注。
    pub fn set_router(&self, router: crate::providers::ModelRouter) {
        self.semantics.set_router(router);
    }

    /// 前台窗口切换（或同一窗口的标题变化）时调用。
    ///
    /// 只有"投入度变了"才记一段新的驻留：同一应用里切换同类页面不打断统计，
    /// 从 Jira 切到 Bilibili 这类真正的上下文变化才会被记上一笔。
    pub fn observe_foreground(&self, process: &str, title: &str, pid: u32, at_ms: i64, allow_llm: bool) {
        if process.trim().is_empty() || pid == std::process::id() {
            return;
        }
        let engagement = self.semantics.classify(process, title);
        // 判不出来时才排一次 LLM 标注；内部有全局冷却与在飞互斥，重复调用无副作用。
        if allow_llm && engagement == Engagement::Unknown {
            self.semantics.request_llm(process.to_string(), title.to_string());
        }
        let mut inner = self.inner.lock();
        if let Some(last) = inner.visits.back_mut() {
            if last.engagement == engagement && last.process == process {
                // 同类页面切换：只刷新标题，避免把一键一页算成一次上下文切换。
                last.title.clear();
                last.title.push_str(title);
                prune(&mut inner, at_ms);
                recompute(&self.semantics, &mut inner, at_ms);
                return;
            }
        }
        inner.visits.push_back(Visit {
            at_ms,
            process: process.to_string(),
            title: title.to_string(),
            engagement,
        });
        if inner.visits.len() > MAX_VISITS {
            inner.visits.pop_front();
        }
        prune(&mut inner, at_ms);
        recompute(&self.semantics, &mut inner, at_ms);
    }

    /// 系统空闲秒数采样。`None` 表示本次读取失败（记为未知，不当作"没输入"）。
    pub fn observe_input_idle(&self, idle_secs: Option<f64>, now_ms: i64) {
        let idle = idle_secs.filter(|value| value.is_finite());
        let active = idle.map(|value| value < ACTIVE_IDLE_SECS);
        let mut inner = self.inner.lock();
        inner.contact_idle_sample = idle.map(|seconds| (now_ms, seconds));
        // 用户回来了是即时事实：不吃缓存，立刻重新融合。
        let resume = inner.posture == Posture::Away && active == Some(true);
        if let Some(value) = idle {
            inner.idle_secs = Some(value);
        }
        if active == Some(true) {
            inner.last_input_at_ms = Some(now_ms);
        }
        match inner.buckets.back_mut() {
            Some((at, slot)) if now_ms.saturating_sub(*at) < BUCKET_MS => {
                if active == Some(true) {
                    *slot = Some(true);
                } else if slot.is_none() {
                    *slot = active;
                }
            }
            _ => inner.buckets.push_back((now_ms, active)),
        }
        while inner
            .buckets
            .front()
            .is_some_and(|(at, _)| now_ms.saturating_sub(*at) > INPUT_WINDOW_MS)
        {
            inner.buckets.pop_front();
        }
        if resume || now_ms.saturating_sub(inner.computed_at) >= CUE_TTL_MS {
            recompute(&self.semantics, &mut inner, now_ms);
        }
    }

    /// 取当前线索。融合结果有 5 秒缓存，前端高频轮询也不会重复计算。
    pub fn cue(&self, now_ms: i64) -> PetCue {
        let mut inner = self.inner.lock();
        if now_ms.saturating_sub(inner.computed_at) >= CUE_TTL_MS {
            recompute(&self.semantics, &mut inner, now_ms);
        }
        inner.cue.clone()
    }

    pub(crate) fn contact_window(&self, now_ms: i64, away_threshold: f64) -> ContactWindow {
        let mut inner = self.inner.lock();
        if now_ms.saturating_sub(inner.computed_at) >= CUE_TTL_MS {
            recompute(&self.semantics, &mut inner, now_ms);
        }
        let foreground_meeting = inner.visits.back().map_or(inner.cue.meeting,
            |visit| visit.engagement == Engagement::Meeting);
        let idle = inner.contact_idle_sample.filter(|(at, _)|
            (0..=2 * BUCKET_MS).contains(&now_ms.saturating_sub(*at)))
            .map(|(_, seconds)| seconds);
        contact_window(&inner.cue, foreground_meeting, idle, away_threshold)
    }

    /// 世界感知关闭时把姿态压回中性，避免残留"深度专注"让桌宠一直贴着边。
    pub fn reset(&self, now_ms: i64) {
        let mut inner = self.inner.lock();
        inner.visits.clear();
        inner.buckets.clear();
        inner.last_input_at_ms = None;
        inner.idle_secs = None;
        inner.contact_idle_sample = None;
        inner.posture = Posture::Casual;
        inner.candidate = None;
        inner.cue = PetCue::neutral(now_ms);
        inner.computed_at = now_ms;
    }
}

fn prune(inner: &mut Inner, now_ms: i64) {
    let cutoff = now_ms.saturating_sub(WINDOW_MS);
    while inner.visits.front().is_some_and(|visit| visit.at_ms < cutoff) {
        inner.visits.pop_front();
    }
}

struct Stats {
    total_ms: i64,
    work_ms: i64,
    meeting_ms: i64,
    foreground_meeting: bool,
    leisure_ms: i64,
    media_ms: i64,
    unknown_ms: i64,
    dwell_ms: i64,
    switches: usize,
    idle_secs: f64,
    input_ratio: Option<f32>,
    known_bucket_ratio: f32,
    top_process: String,
    top_engagement: Engagement,
}

impl Stats {
    fn share(&self, ms: i64) -> f32 {
        if self.total_ms > 0 {
            ms as f32 / self.total_ms as f32
        } else {
            0.0
        }
    }

    fn work_share(&self) -> f32 {
        self.share(self.work_ms + self.meeting_ms)
    }

    fn leisure_share(&self) -> f32 {
        self.share(self.leisure_ms + self.media_ms)
    }

    fn switch_per_min(&self) -> f32 {
        let minutes = (self.total_ms as f32 / 60_000.0).max(1.0);
        self.switches as f32 / minutes
    }
}

fn stats(inner: &Inner, now_ms: i64) -> Stats {
    let window_start = now_ms.saturating_sub(WINDOW_MS);
    let count = inner.visits.len();
    let mut out = Stats {
        total_ms: 0,
        work_ms: 0,
        meeting_ms: 0,
        foreground_meeting: inner.visits.back().is_some_and(|visit| visit.engagement == Engagement::Meeting),
        leisure_ms: 0,
        media_ms: 0,
        unknown_ms: 0,
        dwell_ms: 0,
        switches: count.saturating_sub(1),
        idle_secs: 0.0,
        input_ratio: None,
        known_bucket_ratio: 0.0,
        top_process: String::new(),
        top_engagement: Engagement::Unknown,
    };

    // 每个进程的累计驻留，用来挑摘要里"最主要在用的应用"。
    let mut per_process: Vec<(String, i64, Engagement)> = Vec::new();
    for (index, visit) in inner.visits.iter().enumerate() {
        let end = inner
            .visits
            .get(index + 1)
            .map(|next| next.at_ms)
            .unwrap_or(now_ms);
        let start = visit.at_ms.max(window_start);
        let duration = (end - start).max(0);
        if index + 1 == count {
            out.dwell_ms = duration;
        }
        if duration == 0 {
            continue;
        }
        out.total_ms += duration;
        match visit.engagement {
            Engagement::Work => out.work_ms += duration,
            Engagement::Meeting => out.meeting_ms += duration,
            Engagement::Leisure => out.leisure_ms += duration,
            Engagement::Media => out.media_ms += duration,
            Engagement::Unknown => out.unknown_ms += duration,
            Engagement::Communication | Engagement::System => {}
        }
        match per_process.iter_mut().find(|(name, _, _)| *name == visit.process) {
            Some((_, total, _)) => *total += duration,
            None => per_process.push((visit.process.clone(), duration, visit.engagement)),
        }
    }
    if let Some((name, _, engagement)) = per_process.iter().max_by_key(|(_, total, _)| *total) {
        out.top_process.clone_from(name);
        out.top_engagement = *engagement;
    }

    // 输入节奏：只看已知格，样本太少时不猜。
    let known: Vec<bool> = inner
        .buckets
        .iter()
        .filter_map(|(at, slot)| {
            (now_ms.saturating_sub(*at) <= INPUT_WINDOW_MS).then_some(*slot).flatten()
        })
        .collect();
    let capacity = (INPUT_WINDOW_MS / BUCKET_MS).max(1) as f32;
    out.known_bucket_ratio = (known.len() as f32 / capacity).clamp(0.0, 1.0);
    if known.len() >= 5 {
        let active = known.iter().filter(|active| **active).count() as f32;
        out.input_ratio = Some((active / known.len() as f32).clamp(0.0, 1.0));
    }

    // 优先用"最后一次输入时间"推当前空闲：采样循环偶尔卡住也不会把用户误判成离开。
    out.idle_secs = match inner.last_input_at_ms {
        Some(last) => (now_ms.saturating_sub(last) as f64 / 1000.0).max(0.0),
        None => inner.idle_secs.unwrap_or(0.0),
    };
    out
}

fn evaluate(stats: &Stats) -> Posture {
    if stats.idle_secs >= AWAY_IDLE_SECS {
        return Posture::Away;
    }
    if stats.total_ms == 0 {
        return Posture::Casual;
    }
    let work = stats.work_share();
    let leisure = stats.leisure_share();
    let input = stats.input_ratio.unwrap_or(0.5);
    if work >= DEEP_FOCUS_WORK_SHARE
        && input >= DEEP_FOCUS_INPUT_RATIO
        && stats.dwell_ms >= DEEP_FOCUS_DWELL_MS
        && stats.switch_per_min() <= DEEP_FOCUS_SWITCH_PER_MIN
    {
        return Posture::DeepFocus;
    }
    if work >= WORK_SHARE && input >= WORK_INPUT_RATIO {
        return Posture::Working;
    }
    if leisure >= LEISURE_SHARE {
        return Posture::Casual;
    }
    if work >= 0.30 {
        return Posture::Working;
    }
    Posture::Casual
}

fn stable_ms(target: Posture) -> i64 {
    match target {
        Posture::DeepFocus => STABLE_DEEP_FOCUS_MS,
        Posture::Working => STABLE_WORKING_MS,
        Posture::Casual => STABLE_CASUAL_MS,
        Posture::Away => STABLE_AWAY_MS,
    }
}

fn recompute(semantics: &AppSemantics, inner: &mut Inner, now_ms: i64) {
    // LLM 冷启动标注可能刚刚补齐：用缓存里的最新语义刷新当前驻留的投入度。
    if let Some(last) = inner.visits.back_mut() {
        last.engagement = semantics.classify(&last.process, &last.title);
    }
    let stats = stats(inner, now_ms);
    let target = evaluate(&stats);

    if target == inner.posture {
        inner.candidate = None;
    } else {
        // 用户回来是即时事实，不该再等迟滞计时器。
        let instant = inner.posture == Posture::Away && target != Posture::Away;
        if instant {
            inner.posture = target;
            inner.candidate = None;
        } else {
            match inner.candidate {
                Some((pending, since)) if pending == target => {
                    if now_ms.saturating_sub(since) >= stable_ms(target) {
                        inner.posture = target;
                        inner.candidate = None;
                    }
                }
                _ => inner.candidate = Some((target, now_ms)),
            }
        }
    }

    inner.cue = build_cue(inner.posture, &stats, now_ms);
    inner.computed_at = now_ms;
}

fn build_cue(posture: Posture, stats: &Stats, now_ms: i64) -> PetCue {
    let (quiet, edge_bias, gesture_scale, lean_scale, cadence_scale): (f32, f32, f32, f32, f32) =
        match posture {
            Posture::DeepFocus => (0.95, 0.90, 0.08, 2.2, 2.6),
            Posture::Working => (0.62, 0.68, 0.30, 1.5, 1.6),
            Posture::Casual => (0.20, 0.32, 1.00, 1.0, 0.95),
            Posture::Away => (0.15, 0.30, 0.80, 1.6, 1.0),
        };
    // 会议中：无论姿态如何，都不要做动作、不要凑近。
    // Silence must also cover the start of a meeting, before it dominates the rolling window.
    let meeting = stats.foreground_meeting || stats.share(stats.meeting_ms) >= 0.5;
    let (quiet, gesture_scale, lean_scale, cadence_scale) = if meeting {
        (1.0, 0.0, lean_scale.max(1.8), cadence_scale.max(1.8))
    } else {
        (quiet, gesture_scale, lean_scale, cadence_scale)
    };

    let known_share = stats.share(stats.total_ms - stats.unknown_ms);
    let confidence = (known_share * (stats.known_bucket_ratio * 2.0).min(1.0)).clamp(0.0, 1.0);

    PetCue {
        posture,
        meeting,
        quiet,
        edge_bias,
        gesture_scale,
        lean_scale,
        cadence_scale,
        confidence,
        summary: summary(posture, stats),
        updated_at: now_ms,
    }
}

fn summary(posture: Posture, stats: &Stats) -> String {
    if posture == Posture::Away {
        return format!("离开 {} 分钟", (stats.idle_secs / 60.0).round() as i64);
    }
    let app = if stats.top_process.trim().is_empty() {
        String::new()
    } else {
        format!(" · {}", stats.top_process.chars().take(24).collect::<String>())
    };
    let dwell = (stats.dwell_ms / 60_000).max(0);
    let input = stats
        .input_ratio
        .map(|ratio| format!(" · 输入 {}%", (ratio * 100.0).round() as i64))
        .unwrap_or_default();
    format!("{}{} {} 分钟{}", stats.top_engagement.zh(), app, dwell, input)
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contact_requires_a_pause_and_fresh_material_after_focus() {
        let mut cue = PetCue::neutral(0);
        assert_eq!(contact_window(&cue, false, None, 600.0), ContactWindow::Open);
        assert_eq!(contact_window(&cue, true, Some(20.0), 600.0), ContactWindow::Quiet);
        cue.posture = Posture::DeepFocus;
        cue.confidence = 0.8;
        assert_eq!(contact_window(&cue, false, Some(2.0), 600.0), ContactWindow::Quiet);
        assert_eq!(contact_window(&cue, false, None, 600.0), ContactWindow::Quiet);
        let paused = contact_window(&cue, false, Some(13.0), 600.0);
        assert_eq!(paused, ContactWindow::FreshOnly);
        assert!(paused.allows_fresh(20.0));
        assert!(!paused.allows_fresh(60.0));
        assert!(!paused.allows_fresh(-1.0));
        assert_eq!(contact_window(&cue, false, Some(1.0), 600.0), ContactWindow::Quiet);
    }

    #[test]
    fn idle_greeting_window_uses_the_configured_absence_threshold() {
        let mut cue = PetCue::neutral(0);
        cue.posture = Posture::Away;
        assert_eq!(contact_window(&cue, false, Some(300.0), 600.0), ContactWindow::Open);
        assert_eq!(contact_window(&cue, false, Some(600.0), 600.0), ContactWindow::Open);
        assert_eq!(contact_window(&cue, false, Some(601.0), 600.0), ContactWindow::Quiet);
        assert_eq!(contact_window(&cue, false, Some(300.0), 120.0), ContactWindow::Quiet);
        assert_eq!(contact_window(&cue, false, None, 600.0), ContactWindow::Quiet);
    }

    /// 独立目录里的追踪器：不读真实的 app_semantics 缓存。
    fn tracker() -> (AttentionTracker, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let semantics = Arc::new(AppSemantics::new(dir.path().join("semantics.json")));
        (AttentionTracker::new(semantics), dir)
    }

    /// 模拟"用户一直在用某个应用，并且持续有键鼠输入"。
    fn feed(tracker: &AttentionTracker, process: &str, title: &str, from: i64, to: i64) {
        tracker.observe_foreground(process, title, 4242, from, false);
        let mut t = from;
        while t <= to {
            tracker.observe_input_idle(Some(0.4), t);
            t += BUCKET_MS;
        }
    }

    #[test]
    fn sustained_editing_becomes_deep_focus_with_edge_bias() {
        let (tracker, _dir) = tracker();
        let start = 1_000_000;
        feed(&tracker, "Code", "main.rs — vivian", start, start + 7 * 60_000);
        let cue = tracker.cue(start + 7 * 60_000);
        assert_eq!(cue.posture, Posture::DeepFocus);
        assert!(cue.quiet > 0.9, "深度专注时应几乎不出声");
        assert!(cue.edge_bias > 0.8, "深度专注应强烈倾向贴边倚靠");
        assert!(cue.gesture_scale < 0.2, "深度专注不该做花哨动作");
        assert!(cue.lean_scale > 2.0 && cue.cadence_scale > 2.0);
        assert!(cue.summary.contains("工作"), "摘要应能说明白在做什么：{}", cue.summary);
    }

    #[test]
    fn a_short_pause_does_not_send_the_pet_away() {
        let (tracker, _dir) = tracker();
        let start = 2_000_000;
        feed(&tracker, "Code", "main.rs — vivian", start, start + 7 * 60_000);
        // 用户只是停下来思考了 40 秒。
        tracker.observe_input_idle(Some(40.0), start + 7 * 60_000 + 40_000);
        let cue = tracker.cue(start + 7 * 60_000 + 40_000);
        assert_ne!(cue.posture, Posture::Away);
        assert_eq!(cue.posture, Posture::DeepFocus, "短暂停顿不应打断专注姿态");
    }

    #[test]
    fn long_absence_reads_as_away_and_returns_immediately() {
        let (tracker, _dir) = tracker();
        let start = 3_000_000;
        feed(&tracker, "Code", "main.rs — vivian", start, start + 6 * 60_000);
        let left_at = start + 6 * 60_000;
        // 离开两分钟，采样循环仍在跑。
        let mut t = left_at;
        while t <= left_at + 150_000 {
            tracker.observe_input_idle(Some(((t - left_at) as f64) / 1000.0), t);
            t += BUCKET_MS;
        }
        assert_eq!(tracker.cue(left_at + 130_000).posture, Posture::Away);

        // 回来敲一下：不用等迟滞，立刻退出离开姿态。
        tracker.observe_input_idle(Some(0.2), left_at + 150_000);
        let cue = tracker.cue(left_at + 150_000);
        assert_ne!(cue.posture, Posture::Away);
        assert!(cue.quiet < 0.9, "回来后应恢复正常活跃度");
    }

    #[test]
    fn gaming_keeps_the_pet_lively() {
        let (tracker, _dir) = tracker();
        let start = 4_000_000;
        // 游戏中键鼠输入反而稀疏，且不该被判成工作。
        tracker.observe_foreground("steam", "Steam", 4242, start, false);
        let mut t = start;
        while t <= start + 8 * 60_000 {
            tracker.observe_input_idle(Some(if (t / BUCKET_MS) % 5 == 0 { 0.5 } else { 12.0 }), t);
            t += BUCKET_MS;
        }
        let cue = tracker.cue(start + 8 * 60_000);
        assert_eq!(cue.posture, Posture::Casual);
        assert!(cue.quiet < 0.4, "休闲时桌宠应该正常巡游");
        assert!(cue.gesture_scale > 0.8);
    }

    #[test]
    fn browser_tab_switch_changes_the_engagement_of_the_same_process() {
        let (tracker, _dir) = tracker();
        let start = 5_000_000;
        tracker.observe_foreground("chrome", "Jira · 迭代看板", 4242, start, false);
        let mut t = start;
        while t <= start + 4 * 60_000 {
            tracker.observe_input_idle(Some(0.4), t);
            t += BUCKET_MS;
        }
        tracker.observe_foreground("chrome", "哔哩哔哩 视频", 4242, start + 4 * 60_000, false);
        while t <= start + 9 * 60_000 {
            tracker.observe_input_idle(Some(0.4), t);
            t += BUCKET_MS;
        }
        let cue = tracker.cue(start + 9 * 60_000);
        // 后半段是娱乐，但前半段工作仍占 44%；姿态至少不该是深度专注。
        assert_ne!(cue.posture, Posture::DeepFocus);
    }

    #[test]
    fn meeting_forces_silence_even_while_working() {
        let (tracker, _dir) = tracker();
        let start = 6_000_000;
        feed(&tracker, "code", "editor", start - 300_000, start - 2_000);
        tracker.observe_foreground("zoom", "Zoom Meeting", 123, start, false);
        assert!(tracker.cue(start).meeting);
        feed(&tracker, "zoom", "Zoom Meeting", start, start + 8 * 60_000);
        let cue = tracker.cue(start + 8 * 60_000);
        assert!(cue.meeting, "会议标记应透传给行为层");
        assert!(cue.quiet >= 0.99, "会议中必须完全安静");
        assert_eq!(cue.gesture_scale, 0.0);
        assert!(cue.cadence_scale >= 1.8, "会议中巡游间隔要拉长");
    }

    #[test]
    fn no_signal_keeps_the_neutral_cadence() {
        let (tracker, _dir) = tracker();
        let cue = tracker.cue(7_000_000);
        assert_eq!(cue.posture, Posture::Casual);
        assert!(cue.confidence < 0.01);
        assert!((cue.cadence_scale - 0.95).abs() < 0.001);
    }
}
