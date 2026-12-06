//! 记忆写入路径分层路由器（规则过滤）。

/// 记忆目标存储层
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryDestination {
    /// 写入角色私有 MemoryManager（默认）
    Personal,
    /// 写入关系认知事实层 RelationshipFacts
    RelationshipFact,
    /// 写入共享世界记忆层 WorldKnowledge
    SharedWorld,
    /// 不长期存储，只走事件账本
    Ephemeral,
}

/// 路由上下文
pub struct RouteContext<'a> {
    pub content: &'a str,
    pub importance: f64,
    pub channel: &'a str,
}

const PERSISTENCE_KEYWORDS: &[&str] = &[
    "喜欢", "讨厌", "总是", "从来", "习惯", "规则", "约定", "住", "工作", "职业",
];

/// 按重要性、渠道与持久性关键词决定记忆的目标存储层。
pub fn route_sync(ctx: &RouteContext) -> MemoryDestination {
    if ctx.importance < 0.2 && ctx.channel != "cross_character" {
        return MemoryDestination::Ephemeral;
    }
    if ctx.channel == "cross_character" && ctx.importance >= 0.5 {
        return MemoryDestination::RelationshipFact;
    }
    if PERSISTENCE_KEYWORDS.iter().any(|kw| ctx.content.contains(kw)) {
        return MemoryDestination::SharedWorld;
    }
    MemoryDestination::Personal
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_sync_rules() {
        assert_eq!(route_sync(&RouteContext { content: "嗯", importance: 0.1, channel: "direct" }), MemoryDestination::Ephemeral);
        assert_eq!(route_sync(&RouteContext { content: "她很有趣", importance: 0.6, channel: "cross_character" }), MemoryDestination::RelationshipFact);
        assert_eq!(route_sync(&RouteContext { content: "我喜欢喝拿铁", importance: 0.5, channel: "direct" }), MemoryDestination::SharedWorld);
        assert_eq!(route_sync(&RouteContext { content: "今天下雨了", importance: 0.5, channel: "direct" }), MemoryDestination::Personal);
    }
}
