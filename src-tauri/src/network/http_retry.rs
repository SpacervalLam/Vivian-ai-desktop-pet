//! HTTP 连接与重试基础配置。

use serde::{Deserialize, Serialize};

/// 默认连接建立超时（秒）
pub const DEFAULT_CONNECT_TIMEOUT_SECS: u64 = 10;

/// HTTP 重试与超时配置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetryConfig {
    /// 最大重试次数（不含首次请求）
    pub max_retries: u32,
    /// 指数退避基础延迟（毫秒）
    pub base_delay_ms: u64,
    /// 指数退避最大延迟（毫秒）
    pub max_delay_ms: u64,
    /// 请求超时（秒）
    pub timeout_secs: u64,
}

impl Default for RetryConfig {
    fn default() -> Self {
        Self {
            max_retries: 3,
            base_delay_ms: 1000,
            max_delay_ms: 10000,
            timeout_secs: 30,
        }
    }
}
