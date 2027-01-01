use serde::{Deserialize, Serialize};

/// 用户消息附带的图片（base64 内联）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodingImage {
    /// MIME 类型（image/png / image/jpeg / image/webp / image/gif）
    pub media_type: String,
    /// base64 数据（不含 data: 前缀）
    pub data: String,
    /// 原文件名（可空）
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub name: Option<String>,
}
