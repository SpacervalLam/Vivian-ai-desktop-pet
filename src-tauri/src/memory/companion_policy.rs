//! 陪伴对话的记忆边界。进入对话提示词的内容必须有明确用途。
use std::collections::HashSet;

use super::types::MemoryItem;

/// Authored history informs identity; it is not a fresh event or an unsolicited topic.
pub fn is_runtime_material(item: &MemoryItem) -> bool {
    item.metadata["fictional_backstory"] != true
        && !matches!(item.metadata["source"].as_str(), Some("system_seed" | "environment_preset"))
}

/// 内心活动和机器生成的索引不是用户经历的证据。类别由写入方明确声明。
pub fn is_dialogue_evidence(item: &MemoryItem) -> bool {
    super::kinds::recallable(item)
}

/// 长期事实抽取的已知事实只来自长期层，避免拿原话、摘要、想法充当已确认事实。
pub fn is_durable_fact(item: &MemoryItem) -> bool {
    is_dialogue_evidence(item) && super::kinds::kind(item) == super::kinds::RecordKind::Fact
        && !matches!(item.metadata["source"].as_str(), Some("system_seed" | "environment_preset"))
}

/// 近端对话由 DialogueManager 提供；原话缓存只在近期内允许补充，防止它挤掉长期事实。
pub fn is_recallable(item: &MemoryItem, now: f64) -> bool {
    if !is_dialogue_evidence(item) {
        return false;
    }
    match super::kinds::kind(item) {
        super::kinds::RecordKind::Dialogue =>
            now - item.timestamp <= 12.0 * 3600.0,
        _ => true,
    }
}

/// 还在当前对话历史窗口里的原话（无论用户、室友还是角色自己说的）不必再作为记忆重复注入；
/// 滑出窗口后仍可正常召回，角色自己过往的发言也能被记起。
pub fn dialogue_repeated_in_history(item: &MemoryItem, history: &HashSet<String>) -> bool {
    if super::kinds::kind(item) != super::kinds::RecordKind::Dialogue {
        return false;
    }
    let plain = if item.metadata["utterance_format"] == "plain" {
        item.content.trim().to_string()
    } else {
        crate::cross_character::parse_any_speaker_prefix(&item.content).0.trim().to_string()
    };
    !plain.is_empty() && history.contains(&plain)
}

/// 检索融合后的最后一道去重：不同流水线可能为同一句话保存多个副本。
pub fn dedup_recall(items: Vec<MemoryItem>, now: f64, limit: usize) -> Vec<MemoryItem> {
    let mut seen = HashSet::new();
    items.into_iter().filter(|item| {
        if !is_recallable(item, now) {
            return false;
        }
        let plain = if item.metadata["utterance_format"] == "plain" { item.content.clone() }
            else { crate::cross_character::parse_any_speaker_prefix(&item.content).0 };
        let key = super::provenance::recall_key(&item.metadata, &plain);
        !key.is_empty() && seen.insert(key)
    }).take(limit).collect()
}

/// 长对话取首尾而非仅取开头，避免把句末的决定或期限裁掉。
pub fn compact_excerpt(content: &str, max_chars: usize) -> String {
    let chars: Vec<char> = content.chars().collect();
    if chars.len() <= max_chars || max_chars < 16 {
        return chars.into_iter().take(max_chars).collect();
    }
    let head = max_chars * 2 / 3;
    let tail = max_chars - head - 1;
    format!("{}…{}", chars[..head].iter().collect::<String>(),
        chars[chars.len() - tail..].iter().collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::types::Granularity;

    #[test]
    fn runtime_conversations_about_the_developer_are_not_filtered_as_backstory() {
        let mut live = MemoryItem::new("用户问起 AlenTinn 和毕业前的开发故事".into(), Granularity::Summary, 0.5);
        live.metadata = serde_json::json!({"source":"direct"});
        assert!(is_runtime_material(&live));
        for metadata in [serde_json::json!({"source":"system_seed"}),
            serde_json::json!({"source":"environment_preset"}),
            serde_json::json!({"fictional_backstory":true})] {
            let mut authored = live.clone(); authored.metadata = metadata;
            assert!(!is_runtime_material(&authored));
        }
    }

    #[test]
    fn private_thoughts_and_duplicate_turns_stay_out_of_recall() {
        let now = 1_000_000.0;
        let mut thought = MemoryItem::new("我有点无聊".into(), Granularity::Summary, 0.4);
        thought.memory_type = "inner_monologue".into();
        let mut a = MemoryItem::new("喜欢喝茶".into(), Granularity::Summary, 0.8);
        a.memory_type = "preference".into();
        super::super::kinds::initialize_record(&mut a);
        let mut b = a.clone();
        b.id = "another".into();
        let mut old_turn = MemoryItem::new("昨天聊天".into(), Granularity::Turn, 0.3);
        old_turn.memory_type = "short_term".into();
        old_turn.timestamp = now - 13.0 * 3600.0;
        let result = dedup_recall(vec![thought, a, b, old_turn], now, 5);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].content, "喜欢喝茶");
    }

    #[test]
    fn excerpt_keeps_a_decision_at_the_end() {
        let text = format!("{}明天面试", "前情".repeat(30));
        let excerpt = compact_excerpt(&text, 30);
        assert!(excerpt.chars().count() <= 30);
        assert!(excerpt.ends_with("明天面试"));
    }

    #[test]
    fn dialogue_already_in_history_is_not_recalled_twice() {
        let mut own = MemoryItem::new("[I say to User] 行，记住了".into(), Granularity::Turn, 0.3);
        own.memory_type = "short_term".into();
        own.metadata = serde_json::json!({"speaker":"chatgpt","listener":"user","record_kind":"dialogue"});
        let history: HashSet<String> = ["行，记住了".to_string(), "你好".to_string()].into_iter().collect();
        assert!(super::dialogue_repeated_in_history(&own, &history));
        let mut older = own.clone();
        older.content = "[I say to User] 昨天说过、已滑出历史窗口的话".into();
        assert!(!super::dialogue_repeated_in_history(&older, &history));
        let mut fact = own.clone();
        fact.metadata = serde_json::json!({"record_kind":"fact"});
        assert!(!super::dialogue_repeated_in_history(&fact, &history), "only dialogue records dedup against history");
    }
}
