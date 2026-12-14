use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::error::VivianResult;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunnableConfig {
    pub run_id: String,
    pub max_retries: u32,
    pub tags: Vec<String>,
    pub metadata: Value,
    /// 并行执行时单个序列内同时运行的最大任务数（None 表示无限）
    #[serde(default)]
    pub max_concurrency: Option<u32>,
    /// 递归调用上限（默认 25，防无限递归）
    #[serde(default = "default_recursion_limit")]
    pub recursion_limit: u32,
}

fn default_recursion_limit() -> u32 {
    25
}

impl Default for RunnableConfig {
    fn default() -> Self {
        Self {
            run_id: Uuid::new_v4().to_string(),
            max_retries: 2,
            tags: Vec::new(),
            metadata: Value::Object(serde_json::Map::new()),
            max_concurrency: None,
            recursion_limit: default_recursion_limit(),
        }
    }
}

impl RunnableConfig {
    /// 读取 metadata 中的 task_type，默认 `companion`
    pub fn task_type(&self) -> String {
        self.metadata
            .get("task_type")
            .and_then(|v| v.as_str())
            .unwrap_or(crate::providers::base::TASK_COMPANION)
            .to_string()
    }
}

/// 异步可执行的流水线单元。
#[async_trait]
pub trait Runnable: Send + Sync {
    async fn ainvoke(
        &self,
        input: Value,
        config: Option<RunnableConfig>,
    ) -> VivianResult<Value>;
}

#[cfg(test)]
pub struct RunnableLambda {
    pub func: Box<dyn Fn(Value) -> Value + Send + Sync>,
    pub afunc: Option<Box<dyn Fn(Value) -> futures::future::BoxFuture<'static, Value> + Send + Sync>>,
}

#[cfg(test)]
impl RunnableLambda {
    pub fn new<F>(func: F) -> Self
    where
        F: Fn(Value) -> Value + Send + Sync + 'static,
    {
        Self {
            func: Box::new(func),
            afunc: None,
        }
    }

    pub fn with_async<F, Fut>(mut self, afunc: F) -> Self
    where
        F: Fn(Value) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Value> + Send + 'static,
    {
        self.afunc = Some(Box::new(
            move |input: Value| -> futures::future::BoxFuture<'static, Value> { Box::pin(afunc(input)) },
        ));
        self
    }
}

#[cfg(test)]
#[async_trait]
impl Runnable for RunnableLambda {
    async fn ainvoke(&self, input: Value, _config: Option<RunnableConfig>) -> VivianResult<Value> {
        if let Some(afunc) = &self.afunc {
            Ok(afunc(input).await)
        } else {
            Ok((self.func)(input))
        }
    }
}

pub struct RunnableSequence {
    steps: Vec<Box<dyn Runnable>>,
}

impl RunnableSequence {
    pub fn new() -> Self {
        Self { steps: Vec::new() }
    }

    pub fn add_step(&mut self, step: Box<dyn Runnable>) -> &mut Self {
        self.steps.push(step);
        self
    }
}

impl Default for RunnableSequence {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Runnable for RunnableSequence {
    async fn ainvoke(&self, input: Value, config: Option<RunnableConfig>) -> VivianResult<Value> {
        let mut current = input;
        for step in &self.steps {
            current = step.ainvoke(current, config.clone()).await?;
        }
        Ok(current)
    }
}

pub struct TimingMiddleware {
    name: String,
    inner: Box<dyn Runnable>,
}

impl TimingMiddleware {
    pub fn new(name: impl Into<String>, inner: Box<dyn Runnable>) -> Self {
        Self {
            name: name.into(),
            inner,
        }
    }
}

#[async_trait]
impl Runnable for TimingMiddleware {
    async fn ainvoke(&self, input: Value, config: Option<RunnableConfig>) -> VivianResult<Value> {
        let start = std::time::Instant::now();
        let result = self.inner.ainvoke(input, config).await;
        let elapsed_ms = start.elapsed().as_millis() as u64;
        match &result {
            Ok(_) => tracing::info!(
                stage = %self.name,
                elapsed_ms = elapsed_ms,
                "stage completed"
            ),
            Err(e) => tracing::warn!(
                stage = %self.name,
                elapsed_ms = elapsed_ms,
                error = %e,
                "stage failed"
            ),
        }
        match result {
            Ok(mut value) => {
                if let Some(obj) = value.as_object_mut() {
                    let metadata = obj
                        .entry("metadata".to_string())
                        .or_insert_with(|| serde_json::json!({}));
                    if let Some(meta_obj) = metadata.as_object_mut() {
                        let timings = meta_obj
                            .entry("timings".to_string())
                            .or_insert_with(|| serde_json::json!([]));
                        if let Some(arr) = timings.as_array_mut() {
                            arr.push(serde_json::json!({
                                "stage": self.name,
                                "elapsed_ms": elapsed_ms,
                                "success": true,
                            }));
                        }
                    }
                }
                Ok(value)
            }
            Err(e) => Err(e),
        }
    }
}
