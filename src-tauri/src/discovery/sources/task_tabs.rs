//! 隔离任务 tab 自动发现 — 小红书 / 抖音 / 知乎（非 LLM 驱动的后台采集）
//!
//! 模型：经浏览器桥的 `browser_task_tab` 工具在后台静默创建 inactive 标签
//! （不抢占用户焦点、立即静音），加载平台页面后执行内嵌浏览器预置的 DOM
//! 提取器，完成后自动关闭标签。标签与浏览器同 profile，天然
//! 携带平台登录 Cookie，实现需登录态平台的后台发现。
//!
//! 采集本身为纯脚本（无 LLM 参与），候选仍走引擎统一 LLM 评估入库。
//! 需登录态的平台要求内嵌浏览器已上报该平台登录状态。

use serde_json::Value;

use super::ContentCandidate;

/// 每平台单轮采集上限
const TASK_TAB_LIMIT: usize = 20;

/// 一个平台的后台采集配置
struct TaskTabPlan {
    platform: &'static str,
    /// 页面加载后的额外渲染等待（毫秒）
    wait_ms: u64,
    /// 是否要求内嵌浏览器上报该平台已登录
    needs_login: bool,
}

fn task_tab_plans() -> Vec<TaskTabPlan> {
    vec![
        TaskTabPlan {
            platform: "zhihu",
            wait_ms: 1200,
            needs_login: false,
        },
        TaskTabPlan {
            platform: "xiaohongshu",
            wait_ms: 3000,
            needs_login: true,
        },
        TaskTabPlan {
            platform: "douyin",
            wait_ms: 3000,
            needs_login: true,
        },
    ]
}


/// 任务 tab 结果文本（untrusted 包裹 + 可能的双重 JSON 字符串）→ 原始条目数组
fn parse_task_tab_items(text: &str) -> Vec<Value> {
    // 剥离 <UNTRUSTED_PAGE_CONTENT ...> 包裹与转义字符串双重包装
    let text = text.trim();
    let text = if text.starts_with("<UNTRUSTED_PAGE_CONTENT") {
        match (text.find('>'), text.rfind("</UNTRUSTED_PAGE_CONTENT>")) {
            (Some(start), Some(end)) if start < end => text[start + 1..end].trim(),
            _ => return Vec::new(),
        }
    } else { text };
    let Some(value) = crate::discovery::parse_json_tolerant(text) else {
        return Vec::new();
    };
    let value = if let Some(inner) = value.as_str() {
        crate::discovery::parse_json_tolerant(inner).unwrap_or(Value::Null)
    } else {
        value
    };
    value.as_array().cloned().unwrap_or_default()
}

/// 原始条目 → 统一候选
fn raw_to_candidate(platform: &str, item: &Value, source: &str) -> Option<ContentCandidate> {
    let id = item.get("id").and_then(|v| v.as_str())?.to_string();
    let title = item
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if id.is_empty() || title.is_empty() {
        return None;
    }
    let url = item
        .get("url")
        .and_then(|v| v.as_str())
        .filter(|u| u.starts_with("http"))
        .unwrap_or("")
        .to_string();
    Some(ContentCandidate {
        platform: platform.to_string(),
        content_id: id,
        title,
        description: item
            .get("desc")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .chars()
            .take(150)
            .collect(),
        author: item
            .get("author")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        url,
        cover_url: item
            .get("cover")
            .and_then(|v| v.as_str())
            .filter(|c| c.starts_with("http"))
            .unwrap_or("")
            .to_string(),
        duration_secs: 0,
        view_count: item.get("views").and_then(|v| v.as_u64()).unwrap_or(0),
        like_count: item.get("likes").and_then(|v| v.as_u64()).unwrap_or(0),
        pubdate: 0,
        source: source.to_string(),
    })
}


/// 主题驱动的平台内搜索，供知识与语言语料采集使用，不以通用搜索命中为前提。
pub async fn search_platform(char_id: &str, platform: &str, query: &str, limit: usize) -> Result<Vec<ContentCandidate>, String> {
    let plan = task_tab_plans().into_iter().find(|plan| plan.platform == platform)
        .ok_or_else(|| format!("不支持后台搜索平台 {platform}"))?;
    let bridge = crate::browser_bridge::tools::global_bridge().filter(|bridge| bridge.is_connected())
        .ok_or_else(|| "内嵌浏览器未连接，无法读取平台资料".to_string())?;
    if plan.needs_login && !bridge.platform_status()
        .and_then(|(_, status)| status.get(platform).copied()).unwrap_or(false) {
        return Err(format!("请先在内嵌浏览器登录 {platform}，再读取平台资料"));
    }
    let args = serde_json::json!({"platform":platform,"query":query,"extractor":platform,"waitMs":plan.wait_ms});
    // 直调 bridge 会绕过工具包装层，需要先把 platform + query 解析成固定平台 URL。
    let args = crate::browser_bridge::sites::task_args(&args)?;
    let text = bridge.request_tool("browser_task_tab", &args, std::time::Duration::from_secs(25),
        Some(&format!("knowledge:{char_id}"))).await.map_err(|error| error.to_string())?;
    Ok(parse_task_tab_items(&text).iter()
        .filter_map(|item| raw_to_candidate(platform, item, &format!("search:{query}")))
        .take(limit.min(TASK_TAB_LIMIT)).collect())
}

// ============================================================================
// 测试
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_task_tab_items_wrapped() {
        let inner = r#"[{"id":"a1","title":"t","desc":"d","url":"https://www.zhihu.com/question/1","author":"z","cover":"","views":0,"likes":0}]"#;
        let wrapped = format!("<UNTRUSTED_PAGE_CONTENT nonce=\"x\">\n{}\n</UNTRUSTED_PAGE_CONTENT>", inner);
        let items = parse_task_tab_items(&wrapped);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["id"], "a1");
    }

    #[test]
    fn test_parse_task_tab_items_double_wrapped() {
        let inner = r#"[{"id":"a1","title":"t"}]"#.to_string();
        let once = serde_json::to_string(&inner).unwrap();
        let wrapped = format!("<UNTRUSTED_PAGE_CONTENT nonce=\"x\">\n{}\n</UNTRUSTED_PAGE_CONTENT>", once);
        let items = parse_task_tab_items(&wrapped);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["id"], "a1");
    }

    #[test]
    fn test_raw_to_candidate() {
        let item = serde_json::json!({
            "id": "note1",
            "title": "标题",
            "desc": "描述",
            "url": "https://www.xiaohongshu.com/explore/note1",
            "author": "作者",
            "cover": "https://img.example/1.jpg",
        });
        let c = raw_to_candidate("xiaohongshu", &item, "task_tab").unwrap();
        assert_eq!(c.platform, "xiaohongshu");
        assert_eq!(c.content_id, "note1");
        assert_eq!(c.url, "https://www.xiaohongshu.com/explore/note1");
    }
}
