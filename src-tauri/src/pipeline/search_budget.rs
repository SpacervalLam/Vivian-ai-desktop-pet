//! 检索预算（Search Budget）——单次工具循环内检索工具的确定性上限。
//!
//! [`DoomLoopTracker`](super::doom_loop::DoomLoopTracker) 只在「工具 + 参数 + 结果」完全
//! 重复时命中；模型换措辞、换角度的串行检索永远不重复，能把一轮对话拖成十几次调用。
//! 本模块按两个维度封顶：检索调用次数（`web_search` / `platform_search` / `image_search`）与查询条数
//! （一次 `web_search` 可并发携带最多 4 条 `queries`）。超限的检索调用不执行，调用方
//! 停止开新检索，用已有回执收尾。
//!
//! 只约束检索类，不动全局 `max_rounds`：换壁纸、放歌等动作类流程含确认与多步
//! 操作，本来就需要更多轮。

use serde_json::Value;

/// 单次循环内最多允许的检索类工具调用次数。
pub const DEFAULT_MAX_SEARCH_CALLS: u32 = 2;
/// 单次循环内最多允许的查询条数（2 次调用 × 每次最多 4 条并发 query）。
pub const DEFAULT_MAX_SEARCH_QUERIES: u32 = 8;

/// 是否是受检索预算约束的检索工具。
pub fn is_search_tool(tool_name: &str) -> bool {
    matches!(tool_name, "web_search" | "platform_search" | "image_search")
}

/// 单次调用消耗的查询条数。
///
/// `web_search` 与工具自身的执行口径一致：`query` 在前、`queries` 在后，去空白 / 去空串
/// / 去重后计数；参数畸形（0 条有效查询）也按 1 条计。其他检索工具固定 1 条。
pub fn query_count(tool_name: &str, arguments: &Value) -> u32 {
    if tool_name != "web_search" {
        return 1;
    }
    let mut seen: Vec<&str> = Vec::new();
    if let Some(query) = arguments["query"]
        .as_str()
        .map(str::trim)
        .filter(|q| !q.is_empty())
    {
        seen.push(query);
    }
    if let Some(items) = arguments["queries"].as_array() {
        for item in items {
            if let Some(query) = item.as_str().map(str::trim).filter(|q| !q.is_empty()) {
                if !seen.contains(&query) {
                    seen.push(query);
                }
            }
        }
    }
    (seen.len() as u32).max(1)
}

/// 一批待执行调用的准入结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchAdmission {
    /// 与输入调用一一对应；`false` 表示该检索调用超出预算，不应执行。
    pub allowed: Vec<bool>,
    /// 本批中是否出现了被预算拦下的检索调用。
    pub exceeded: bool,
}

/// 一次工具循环内的检索预算计数器。
#[derive(Debug, Clone)]
pub struct SearchBudget {
    max_calls: u32,
    max_queries: u32,
    used_calls: u32,
    used_queries: u32,
}

impl Default for SearchBudget {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_SEARCH_CALLS, DEFAULT_MAX_SEARCH_QUERIES)
    }
}

impl SearchBudget {
    /// `max_calls == 0` 表示不允许任何检索调用（确定性的硬关闭）。
    pub fn new(max_calls: u32, max_queries: u32) -> Self {
        Self {
            max_calls,
            max_queries,
            used_calls: 0,
            used_queries: 0,
        }
    }

    /// 已消耗的 (检索调用次数, 查询条数)。
    pub fn used(&self) -> (u32, u32) {
        (self.used_calls, self.used_queries)
    }

    /// 上限 (检索调用次数, 查询条数)。
    pub fn limits(&self) -> (u32, u32) {
        (self.max_calls, self.max_queries)
    }

    /// 逐条判断一批待执行调用的准入：非检索调用恒放行且不记账；检索调用按顺序消耗
    /// 预算，超出剩余额度的条目标为不允许（不记账）。放行的部分立即计入已用额度——
    /// 调用方随后只执行放行的那部分。
    pub fn admit<'a>(
        &mut self,
        calls: impl IntoIterator<Item = (&'a str, &'a Value)>,
    ) -> SearchAdmission {
        let mut allowed = Vec::new();
        let mut exceeded = false;
        for (tool_name, arguments) in calls {
            if !is_search_tool(tool_name) {
                allowed.push(true);
                continue;
            }
            let queries = query_count(tool_name, arguments);
            let fits = self.used_calls + 1 <= self.max_calls
                && self.used_queries + queries <= self.max_queries;
            if fits {
                self.used_calls += 1;
                self.used_queries += queries;
            } else {
                exceeded = true;
            }
            allowed.push(fits);
        }
        SearchAdmission { allowed, exceeded }
    }

    /// 检索预算用尽后追加给模型的收尾提示（三语言；气泡渠道精简）。
    ///
    /// 由调用方传入语言与渠道形态，本模块保持零应用依赖、可直接进隔离 mini-crate。
    pub fn exhausted_notice(&self, lang: &str, bubble: bool) -> String {
        let (calls, queries) = (self.used_calls, self.used_queries);
        let (max_calls, max_queries) = (self.max_calls, self.max_queries);
        if lang.starts_with("en") {
            if bubble {
                format!("[System] Search budget for this turn is used up ({calls} search calls / {queries} queries; limit {max_calls} / {max_queries}). Stop searching; reply in ONE or TWO sentences from the results already retrieved, and say plainly what could not be verified.")
            } else {
                format!("[System] Search budget for this turn is used up ({calls} search calls / {queries} queries; limit {max_calls} / {max_queries}). Do not search again; answer from the tool results already retrieved and state plainly what remains unverified.")
            }
        } else if lang.starts_with("ja") {
            if bubble {
                format!("[システム] このターンの検索予算は使い切りました（検索 {calls} 回・クエリ {queries} 件、上限 {max_calls} 回 / {max_queries} 件）。検索を止め、取得済みの結果だけを1〜2文で簡潔に伝えてください。確認できなかったことはそのまま伝えてください。")
            } else {
                format!("[システム] このターンの検索予算は使い切りました（検索 {calls} 回・クエリ {queries} 件、上限 {max_calls} 回 / {max_queries} 件）。追加の検索はせず、取得済みのツール結果をもとに答え、確認できなかった点は正直に述べてください。")
            }
        } else if bubble {
            format!("[系统提示] 本轮检索预算已用完（已用 {calls} 次检索、{queries} 条查询，上限 {max_calls} 次 / {max_queries} 条）。不要再搜索，用已拿到的结果一两句话告诉用户，没核实到的就直说。")
        } else {
            format!("[系统提示] 本轮检索预算已用完（已用 {calls} 次检索、{queries} 条查询，上限 {max_calls} 次 / {max_queries} 条）。不要再调用新的检索，基于已拿到的工具结果作答，未能核实的内容如实说明。")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn calls<'a>(items: &'a [(&'a str, Value)]) -> impl Iterator<Item = (&'a str, &'a Value)> + 'a {
        items.iter().map(|(name, args)| (*name, args))
    }

    #[test]
    fn default_budget_allows_two_full_batches_and_blocks_the_third() {
        let mut budget = SearchBudget::default();
        let four = json!({"queries": ["a", "b", "c", "d"]});
        let first = budget.admit(calls(&[("web_search", four.clone())]));
        assert!(!first.exceeded && first.allowed == vec![true]);
        let second = budget.admit(calls(&[("web_search", four.clone())]));
        assert!(!second.exceeded && second.allowed == vec![true]);
        assert_eq!(budget.used(), (2, 8));

        let third = budget.admit(calls(&[("web_search", json!({"query": "e"}))]));
        assert!(third.exceeded && third.allowed == vec![false]);
        assert_eq!(budget.used(), (2, 8), "rejected search must not consume budget");
    }

    #[test]
    fn query_count_matches_web_search_dedupe_and_trimming() {
        assert_eq!(query_count("web_search", &json!({"query": "rust"})), 1);
        assert_eq!(query_count("web_search", &json!({"query": "a", "queries": ["a", "b"]})), 2);
        assert_eq!(query_count("web_search", &json!({"queries": ["x", " x ", "x", "y"]})), 2);
        assert_eq!(query_count("web_search", &json!({"query": "  ", "queries": ["", " z "]})), 1);
        assert_eq!(query_count("web_search", &json!({})), 1, "malformed call still costs one query");
        assert_eq!(query_count("platform_search", &json!({"query": "b站"})), 1);
    }

    #[test]
    fn non_search_calls_never_consume_budget() {
        let mut budget = SearchBudget::new(0, 0);
        let admission = budget.admit(calls(&[
            ("wallpaper_set", json!({"id": 1})),
            ("read_content", json!({"url": "https://example.com"})),
            ("web_search", json!({"query": "x"})),
        ]));
        assert_eq!(admission.allowed, vec![true, true, false]);
        assert!(admission.exceeded);
        assert_eq!(budget.used(), (0, 0));
    }

    #[test]
    fn batch_admits_in_order_and_keeps_non_search_calls() {
        let mut budget = SearchBudget::default();
        let admission = budget.admit(calls(&[
            ("web_search", json!({"query": "a"})),
            ("share_link", json!({"url": "https://example.com"})),
            ("web_search", json!({"queries": ["b", "c"]})),
            ("web_search", json!({"query": "d"})),
            ("platform_search", json!({"query": "e"})),
        ]));
        assert_eq!(admission.allowed, vec![true, true, true, false, false]);
        assert!(admission.exceeded);
        assert_eq!(budget.used(), (2, 3));
    }

    #[test]
    fn query_budget_can_bind_before_call_budget() {
        let mut budget = SearchBudget::new(5, 4);
        let first = budget.admit(calls(&[("web_search", json!({"queries": ["a", "b", "c"]}))]));
        assert!(!first.exceeded && first.allowed == vec![true]);
        let second = budget.admit(calls(&[("web_search", json!({"queries": ["d", "e"]}))]));
        assert!(second.exceeded && second.allowed == vec![false]);
        assert_eq!(budget.used(), (1, 3));
    }

    #[test]
    fn image_search_counts_once_per_request() {
        assert!(is_search_tool("image_search"));
        assert_eq!(query_count("image_search", &json!({"count": 6})), 1);
    }

    #[test]
    fn platform_search_shares_the_same_budget() {
        let mut budget = SearchBudget::new(2, 8);
        assert!(!budget.admit(calls(&[("platform_search", json!({"query": "a"}))])).exceeded);
        assert!(!budget.admit(calls(&[("web_search", json!({"query": "b"}))])).exceeded);
        let blocked = budget.admit(calls(&[("platform_search", json!({"query": "c"}))]));
        assert!(blocked.exceeded && blocked.allowed == vec![false]);
        assert_eq!(budget.used(), (2, 2));
    }

    #[test]
    fn empty_batch_is_admitted_without_side_effects() {
        let mut budget = SearchBudget::default();
        let empty: [(&str, Value); 0] = [];
        let admission = budget.admit(calls(&empty));
        assert!(admission.allowed.is_empty() && !admission.exceeded);
        assert_eq!(budget.used(), (0, 0));
        assert_eq!(budget.limits(), (2, 8));
    }

    #[test]
    fn exhausted_notice_is_localized_and_reports_usage() {
        let mut budget = SearchBudget::default();
        budget.admit(calls(&[("web_search", json!({"queries": ["a", "b"]}))]));
        let zh = budget.exhausted_notice("zh-CN", true);
        assert!(zh.contains("已用 1 次检索、2 条查询") && zh.contains("上限 2 次 / 8 条"));
        let ja = budget.exhausted_notice("ja", false);
        assert!(ja.contains("検索予算") && ja.contains("検索 1 回・クエリ 2 件"));
        let en = budget.exhausted_notice("en", true);
        assert!(en.contains("1 search calls / 2 queries") && en.contains("ONE or TWO sentences"));
        assert_ne!(en, budget.exhausted_notice("en", false));
    }
}
