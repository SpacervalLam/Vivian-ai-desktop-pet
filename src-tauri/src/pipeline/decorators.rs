//! 流水线错误重试判定

use crate::error::VivianError;
use crate::resilience::classified_retry_verdict;

/// 判断错误是否值得重试。
///
/// `Provider` 变体按结构化状态码走 provider 映射表区分可重试与不可重试故障；
/// 解析不出状态码时默认按可重试处理。
pub fn is_retryable(err: &VivianError) -> bool {
    match err {
        VivianError::Provider(msg) => classified_retry_verdict(msg).unwrap_or(true),
        VivianError::Network(_)
        | VivianError::Timeout(_)
        | VivianError::Io(_)
        | VivianError::Database(_) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retryable_error_classification() {
        assert!(is_retryable(&VivianError::Network("timeout".into())));
        assert!(is_retryable(&VivianError::Timeout("slow".into())));
        assert!(!is_retryable(&VivianError::Config("bad".into())));
        assert!(!is_retryable(&VivianError::Provider("(401) invalid_api_key".into())));
        assert!(is_retryable(&VivianError::Provider("(429) rate limit exceeded".into())));
    }
}
