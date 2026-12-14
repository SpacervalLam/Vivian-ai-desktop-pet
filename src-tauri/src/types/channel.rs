//! 会话渠道分类。
//!
//! 渠道名是消息契约的一部分（`direct` / `wechat` / `wechat_group` / `broadcast` /
//! `cross_character` / `proactive` …），各处只应从这里取「某一类渠道」的定义，
//! 不要各自 `matches!`，否则新增渠道时必然漏掉其中一处。

/// 一对一会话：桌宠面对面私聊，或微信私聊。
///
/// 群聊、广播、室友通道都不算：它们要么有第三方在场，要么是当众发言。
pub fn is_private(channel: &str) -> bool {
    matches!(channel, "direct" | "wechat")
}

/// 共享词汇（黑话/昵称）适用的对偶渠道。
///
/// 在 [`is_private`] 之外还接受历史数据里的空渠道与 `private` 别名——这两个值
/// 只出现在旧记录里，按一对一会话处理才能让老词汇继续生效。
pub fn is_pair_vocabulary(channel: &str) -> bool {
    channel.is_empty() || channel == "private" || is_private(channel)
}
