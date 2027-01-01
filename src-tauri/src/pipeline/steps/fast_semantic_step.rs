//! 快速语义分析步骤 + 并行执行容器。
//!
//! ## FastSemanticStep
//! 在 LLM 主调用前对用户输入做多维度嵌入分类（情绪/意图/话题/记忆重要性/关系信号），
//! 驱动 prompt 动态组装。失败时仅记录日志并跳过，不阻塞主对话流。
//!
//! ## ParallelStep
//! 并行执行两个子 Runnable，合并结果到单一 PipelineState。
//! 用于让 FastSemanticStep 与 QueryRewriteStep 并行执行，缩短用户等待时间：
//! 耗时 = max(嵌入, LLM 改写) 而非 sum。

use async_trait::async_trait;
use serde_json::Value;
use std::sync::Arc;

use crate::cross_character::parse_speaker_prefix;
use crate::emotion::FastSemanticAnalyzer;
use crate::error::VivianResult;
use crate::pipeline::base::{Runnable, RunnableConfig};
use crate::pipeline::state::PipelineState;
use crate::emotion::FastPerceptionResult;
use futures::future::{BoxFuture, FutureExt, Shared};

type Analysis = Result<FastPerceptionResult, String>;

fn start_analysis(analyzer: Arc<FastSemanticAnalyzer>, text: String, ready: impl FnOnce(Arc<Vec<f32>>) + Send + 'static) -> impl std::future::Future<Output = Analysis> + Send {
    // Submit immediately, even if the consumer won't poll until after assignment.
    let job = tokio::task::spawn_blocking(move || analyzer.analyze_with_vector(&text, ready));
    async move { job.await.unwrap_or_else(|error| Err(format!("语义分类任务失败: {error}"))) }
}

pub(crate) struct SpeakerQuery {
    pub(crate) vector: tokio::sync::oneshot::Receiver<Arc<Vec<f32>>>,
    pub(crate) started: tokio::time::Instant,
    pub(crate) budget: std::time::Duration,
}

pub(crate) struct SpokenAnalysis {
    analyzer: Arc<FastSemanticAnalyzer>,
    text: String,
    result: Shared<BoxFuture<'static, Analysis>>,
}

tokio::task_local! {
    pub(crate) static SPOKEN_ANALYSIS: Option<SpokenAnalysis>;
}

impl SpokenAnalysis {
    pub(crate) fn start(analyzer: Arc<FastSemanticAnalyzer>, message: &str) -> Option<(Self, SpeakerQuery)> {
        let text = message.trim();
        if text.is_empty() || text.starts_with(['/', '[']) || text.len() > 4096
            || crate::pipeline::injection_guard::guard_user_content(text).1.is_injected() {
            return None;
        }
        let (send, vector) = tokio::sync::oneshot::channel();
        let query = SpeakerQuery {
            vector, started: tokio::time::Instant::now(),
            budget: crate::spoken_turn::followup_budget(analyzer.query_latency_p90()),
        };
        let result = start_analysis(analyzer.clone(), text.into(), move |embedding| {
            let _ = send.send(embedding);
        }).boxed().shared();
        Some((Self { analyzer, text: text.into(), result }, query))
    }
}

/// 快速语义分析步骤。
pub struct FastSemanticStep {
    analyzer: Arc<FastSemanticAnalyzer>,
    char_id: String,
}

impl FastSemanticStep {
    pub fn new(analyzer: Arc<FastSemanticAnalyzer>, char_id: String) -> Self {
        Self { analyzer, char_id }
    }
}

#[async_trait]
impl Runnable for FastSemanticStep {
    async fn ainvoke(&self, input: Value, _config: Option<RunnableConfig>) -> VivianResult<Value> {
        let mut state = PipelineState::from_json(input);

        if state.user_input.is_empty() || state.is_command {
            return Ok(state.to_json());
        }

        // 主动开场（回归问候 / 首次破冰）时 user_input 不是用户说的话，
        // 而是系统合成的触发模板（形如"用户回来了。现在是evening。请自然地打个招呼。"）。
        // 对这段模板做情绪/意图分类没有意义：实测得出 emotion=angry / intent=goodbye，
        // 并把"用户要离开了，温暖道别"这类与"用户刚回来"完全相反的 guidance 注入 prompt。
        // 模型随后忽略这套自相矛盾的指令，感知层对开场语气就此失效。
        if state.metadata.get("proactive_greeting").and_then(|v| v.as_bool()) == Some(true) {
            return Ok(state.to_json());
        }

        // 跨角色来话不是用户发言。不能把角色间的打趣/陈述误判成用户情绪、意图或关系信号，
        // 否则这些错误标签会被注入接收角色的回复提示（例如把闲聊判成 bored/goodbye/coldness）。
        let input = state.user_input.strip_prefix("（你从忙碌状态下被用户呼唤）\n").unwrap_or(&state.user_input);
        let (analyze_text, speaker_id) = parse_speaker_prefix(input);
        if speaker_id != "user" || state.current_channel == "cross_character" {
            tracing::debug!(
                "[FastSemanticStep:{}] 跳过非用户输入的语义分类: speaker={}, channel={}",
                self.char_id,
                speaker_id,
                state.current_channel
            );
            return Ok(state.to_json());
        }
        // Embedding providers expose a synchronous API (including remote HTTP).
        // Move it off the async worker so join! can actually poll its other branches.
        let pending = SPOKEN_ANALYSIS.try_with(|slot| {
            slot.as_ref().filter(|job| job.text == analyze_text && Arc::ptr_eq(&job.analyzer, &self.analyzer))
                .map(|job| job.result.clone())
        }).ok().flatten();
        let analysis = match pending {
            Some(result) => {
                let started = std::time::Instant::now();
                let analysis = result.await;
                tracing::info!(character = %self.char_id, wait_ms = started.elapsed().as_millis() as u64,
                    success = analysis.is_ok(), "[SpokenTurn] shared semantic analysis");
                analysis
            }
            None => start_analysis(self.analyzer.clone(), analyze_text, |_| {}).await,
        };
        match analysis {
            Ok(mut perception) => {
                // 复用同一份嵌入分类结果（表情判定用的就是 emotion 维度），
                // 挑选当前情境最合适的"建议句式"并追加到 guidance，
                // 随既有的 fast_perception_guidance prompt 段注入。
                if let Some(pattern_text) = crate::emotion::pattern_library::select_guidance(
                    &perception,
                    &self.char_id,
                ) {
                    if perception.guidance.is_empty() {
                        perception.guidance = pattern_text;
                    } else {
                        perception.guidance.push_str("\n");
                        perception.guidance.push_str(&pattern_text);
                    }
                }
                if !perception.guidance.is_empty() {
                    tracing::debug!(
                        "[FastSemanticStep:{}] emotion={} intent={} topics={} memory={} rel={} guidance=\"{}\"",
                        self.char_id,
                        perception.emotion.emotion,
                        perception.intent.label,
                        perception.topics.iter().map(|t| t.label.as_str()).collect::<Vec<_>>().join(","),
                        perception.memory_importance.label,
                        perception.relationship_signal.label,
                        perception.guidance
                    );
                }
                state.fast_perception = Some(perception.clone());
                // 同步填充认知知识需求评估（FastPerceptionResult 已包含 epistemic_assessment）
                state.epistemic_assessment = Some(perception.epistemic_assessment);
                // 同步填充日程通知信号评估
                state.schedule_assessment = Some(perception.schedule_assessment);
            }
            Err(e) => {
                tracing::warn!(
                    "[FastSemanticStep:{}] 快速语义感知失败，跳过：{}",
                    self.char_id,
                    e
                );
            }
        }

        Ok(state.to_json())
    }
}

/// 并行执行两个子 Runnable，合并结果。
///
/// 两个分支各自收到输入 PipelineState 的克隆，独立执行后合并：
/// - 分支 A 的结果作为 base，分支 B 的非默认字段合并进去
/// - metadata 执行 JSON 对象逐键覆盖
pub struct ParallelStep {
    a: Box<dyn Runnable>,
    b: Box<dyn Runnable>,
}

impl ParallelStep {
    pub fn new(a: Box<dyn Runnable>, b: Box<dyn Runnable>) -> Self {
        Self { a, b }
    }
}

#[async_trait]
impl Runnable for ParallelStep {
    async fn ainvoke(&self, input: Value, config: Option<RunnableConfig>) -> VivianResult<Value> {
        let input_a = input.clone();
        let input_b = input;

        let (res_a, res_b) = tokio::join!(
            self.a.ainvoke(input_a, config.clone()),
            self.b.ainvoke(input_b, config),
        );

        let mut state_a = PipelineState::from_json(res_a?);
        let state_b = PipelineState::from_json(res_b?);
        state_a.merge_parallel_result(state_b);
        Ok(state_a.to_json())
    }
}

#[cfg(test)]
#[path = "routing_tests.rs"]
mod routing_tests;
