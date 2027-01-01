//! 关系叙事窄通道：只存「我们之间」的可讲述事件，与事实检索完全分开。
//!
//! 边界要说清：
//! - `Subjective`（私有想法）仍然永不召回；这里只收「她愿意说出口」的那一句。
//! - Stage 2/3 全量摘要仍然不恢复；这里不重述会话，只编译关系。
//! - 每条都带证据指针，指针只落盘、不进 prompt——审计能追溯，模型不会念出来。
//!
//! 独立 JSON 文件而不是塞进 entries 表：它不参与通用检索、冲突仲裁和衰减，
//! 生命周期由本模块自己管。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::error::{VivianError, VivianResult};
use crate::types::response::ChatMessage;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NarrativeKind {
    /// 共同经历过的一件小事
    SharedExperience,
    /// 说过但还没兑现的约定
    OpenHook,
    /// 她愿意说出口的、关于用户或两人的私下看法
    VoicedThought,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NarrativeEntry {
    pub id: String,
    pub kind: NarrativeKind,
    pub text: String,
    /// 指向产生这条叙事的原始消息，只用于审计。
    pub evidence_message_id: String,
    pub evidence_quote: String,
    pub created_at: i64,
    #[serde(default)]
    pub private_exchange_verified: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recall_aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_mentioned_at: Option<i64>,
}

/// 叙事是长期关系资产，但不能无限增长；超出后丢最旧的。
const MAX_ENTRIES: usize = 60;
const MENTION_COOLDOWN_SECS: i64 = 7 * 86_400;
static WRITE_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

fn file_path(char_id: &str) -> PathBuf {
    crate::utils::path::get_character_data_dir(char_id).join("relationship_narrative.json")
}

pub fn load(char_id: &str) -> Vec<NarrativeEntry> {
    let Ok(raw) = std::fs::read_to_string(file_path(char_id)) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<NarrativeEntry>>(&raw).unwrap_or_default()
}

/// 合并去重：同一证据 + 同一类型只保留一条，新版本覆盖旧版本。
pub fn merge_entries(
    existing: Vec<NarrativeEntry>,
    incoming: Vec<NarrativeEntry>,
    cap: usize,
) -> Vec<NarrativeEntry> {
    let mut out = existing;
    for mut entry in incoming {
        if let Some(slot) = out.iter_mut().find(|e| {
            e.evidence_message_id == entry.evidence_message_id && e.kind == entry.kind
        }) {
            entry.last_mentioned_at = entry.last_mentioned_at.max(slot.last_mentioned_at);
            if entry.recall_aliases.is_empty() {
                entry.recall_aliases = std::mem::take(&mut slot.recall_aliases);
            }
            *slot = entry;
        } else {
            out.push(entry);
        }
    }
    out.sort_by_key(|e| e.created_at);
    if out.len() > cap {
        let skip = out.len() - cap;
        out.drain(..skip);
    }
    out
}

pub fn append(char_id: &str, incoming: Vec<NarrativeEntry>) -> VivianResult<()> {
    if incoming.is_empty() {
        return Ok(());
    }
    let _guard = WRITE_LOCK.lock();
    save(char_id, &merge_entries(load(char_id), incoming, MAX_ENTRIES))
}

pub fn clear(char_id: &str) -> VivianResult<()> {
    let _guard = WRITE_LOCK.lock();
    let path = file_path(char_id);
    if path.exists() {
        std::fs::remove_file(&path)?;
    }
    Ok(())
}

fn save(char_id: &str, entries: &[NarrativeEntry]) -> VivianResult<()> {
    let path = file_path(char_id);
    let raw = serde_json::to_string_pretty(entries)
        .map_err(|e| VivianError::Memory(format!("序列化关系叙事失败: {e}")))?;
    crate::utils::fs::write_atomic(&path, &raw)
        .map_err(|e| VivianError::Memory(format!("提交关系叙事失败: {e}")))?;
    Ok(())
}

pub(crate) fn eligible_turn(channel: &str, communication: &serde_json::Value, char_id: &str) -> bool {
    crate::types::channel::is_private(channel)
        && communication["speaker"].as_str() == Some("user")
        && communication["listener"].as_str() == Some(char_id)
        && communication["knowledge_source"].as_str() == Some("direct")
}

fn ranked_context<'a>(
    entries: &'a [NarrativeEntry], query: &str, history: &[ChatMessage], now: i64, explicit: bool,
) -> Vec<&'a NarrativeEntry> {
    let terms = topic_terms(query);
    if terms.is_empty() {
        return Vec::new();
    }
    let mut ranked: Vec<_> = entries.iter()
        // Agreements have their own lifecycle. Old sidecar entries lack verified
        // visibility and their evidence cannot establish it at recall time.
        .filter(|entry| entry.private_exchange_verified && entry.kind != NarrativeKind::OpenHook)
        .filter(|entry| explicit || entry.last_mentioned_at.is_none_or(|at| now.saturating_sub(at) >= MENTION_COOLDOWN_SECS))
        .filter_map(|entry| {
            let matches = relevance(entry, query, &terms);
            if matches == 0 {
                return None;
            }
            let recently_mentioned = !explicit && history.iter().rev().filter(|message| message.role == "assistant")
                .take(3).any(|message| mentions(entry, &message.content));
            (!recently_mentioned).then_some((matches, entry))
        })
        .collect();
    ranked.sort_by_key(|(matches, entry)| std::cmp::Reverse((*matches, entry.created_at)));
    ranked.into_iter().map(|(_, entry)| entry).collect()
}

fn relevance(entry: &NarrativeEntry, text: &str, terms: &[String]) -> usize {
    let mut evidence = topic_terms(&entry.text);
    evidence.extend(topic_terms(&entry.evidence_quote));
    let lexical = terms.iter().filter(|term| evidence.contains(term)).count();
    let normalized = text.to_lowercase();
    let alias = entry.recall_aliases.iter().any(|alias| !alias.is_empty() && normalized.contains(alias));
    lexical.max(usize::from(alias) * 2)
}

fn mentions(entry: &NarrativeEntry, reply: &str) -> bool {
    relevance(entry, reply, &topic_terms(reply)) >= 2
}

pub(crate) fn explicit_recall(input: &str) -> bool {
    let lower = input.to_lowercase();
    ["还记得", "记不记得", "回忆一下", "以前说过", "do you remember", "remind me what",
        "覚えてる", "覚えていますか", "思い出して"].iter().any(|cue| lower.contains(cue))
}

fn topic_terms(text: &str) -> Vec<String> {
    const GENERIC: &[&str] = &[
        "一起", "昨天", "昨晚", "上次", "下次", "明天", "那次", "当时", "终于", "还是",
        "together", "yesterday", "last", "time", "next", "tomorrow",
        "一緒", "昨日", "前回", "今度", "明日",
    ];
    super::recall_policy::query_terms(text).into_iter()
        .filter(|term| !GENERIC.contains(&term.as_str())).collect()
}

/// 渲染注入段。证据指针不输出：模型不该学习或复述内部 ID。
/// 附带柔化相对时间（如「上个月左右」「昨晚」），让模型感知共同经历的时间纵深。
pub fn render_context(entries: &[NarrativeEntry], limit: usize) -> String {
    let mut chosen: Vec<&NarrativeEntry> = entries.iter().rev().take(limit).collect();
    if chosen.is_empty() {
        return String::new();
    }
    chosen.reverse();
    let now = chrono::Local::now();
    let lang = crate::i18n::get_language();
    let lines: Vec<String> = chosen
        .iter()
        .map(|entry| {
            let label = match entry.kind {
                NarrativeKind::SharedExperience => "共同经历",
                NarrativeKind::OpenHook => "未兑现的约定",
                NarrativeKind::VoicedThought => "她愿意说出口的看法",
            };
            if entry.created_at > 0 {
                let age = crate::utils::prompt_time::format_fuzzy_memory_age(
                    entry.created_at as f64,
                    now,
                    &lang,
                );
                format!("- [{label} · {age}] {}", entry.text)
            } else {
                format!("- [{label}] {}", entry.text)
            }
        })
        .collect();
    format!(
        "[RELATIONSHIP_NARRATIVE]\n{}\n[/RELATIONSHIP_NARRATIVE]\n\
         以上是你们之间真实发生过的脉络，不是台词；自然带出即可，不要逐条复述、不要宣称记得所有细节。\n\
         未兑现的约定只能说它仍未完成，不能编造已经做到。",
        lines.join("\n")
    )
}

pub(crate) fn context(
    char_id: &str, query: &str, history: &[ChatMessage],
    dialogue: &crate::dialogue::DialogueManager, explicit: bool,
) -> Option<(String, String)> {
    let entries = load(char_id);
    let ranked = ranked_context(&entries, query, history, chrono::Utc::now().timestamp(), explicit);
    if ranked.is_empty() { return None; }
    let ids: Vec<_> = ranked.iter().map(|entry| entry.evidence_message_id.clone()).collect();
    let existing = dialogue.existing_history_source_ids(&ids).ok()?;
    let entry = ranked.into_iter().find(|entry| existing.contains(&entry.evidence_message_id))?;
    Some((entry.id.clone(), render_context(std::slice::from_ref(entry), 1)))
}

pub(crate) fn record_mention(char_id: &str, id: &str, reply: &str, now: i64) -> VivianResult<()> {
    let _guard = WRITE_LOCK.lock();
    let mut entries = load(char_id);
    let Some(entry) = entries.iter_mut().find(|entry| entry.id == id && mentions(entry, reply)) else {
        return Ok(());
    };
    entry.last_mentioned_at = entry.last_mentioned_at.max(Some(now));
    save(char_id, &entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, kind: NarrativeKind, text: &str, at: i64) -> NarrativeEntry {
        NarrativeEntry {
            id: id.to_string(),
            kind,
            text: text.to_string(),
            evidence_message_id: format!("msg-{id}"),
            evidence_quote: "原话".to_string(),
            created_at: at,
            private_exchange_verified: true,
            recall_aliases: vec![],
            last_mentioned_at: None,
        }
    }

    #[test]
    fn merge_dedupes_by_evidence_and_kind() {
        let old = vec![entry("a", NarrativeKind::SharedExperience, "旧文", 1)];
        let new = vec![
            entry("a", NarrativeKind::SharedExperience, "新文", 2),
            entry("b", NarrativeKind::OpenHook, "下次带书", 3),
        ];
        let merged = merge_entries(old, new, 10);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].text, "新文");
    }

    #[test]
    fn merge_caps_oldest_first() {
        let old: Vec<_> = (0..5)
            .map(|i| entry(&i.to_string(), NarrativeKind::SharedExperience, "x", i))
            .collect();
        let merged = merge_entries(old, vec![], 3);
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0].created_at, 2);
    }

    #[test]
    fn context_keeps_only_evidence_free_text() {
        let entries = vec![entry("a", NarrativeKind::VoicedThought, "她其实挺在意那次对话", 1)];
        let text = render_context(&entries, 3);
        assert!(text.contains("她其实挺在意那次对话"));
        assert!(!text.contains("msg-a"));
        assert!(!text.contains("原话"));
    }

    #[test]
    fn empty_entries_render_nothing() {
        assert_eq!(render_context(&[], 3), String::new());
    }

    #[test]
    fn recall_requires_matching_topic_verified_scope_and_no_recent_repeat() {
        let mut legacy = entry("legacy", NarrativeKind::SharedExperience, "香草蛋糕", 4);
        legacy.private_exchange_verified = false;
        let entries = [
            entry("a", NarrativeKind::SharedExperience, "那天一起试做柠檬蛋糕", 1),
            entry("b", NarrativeKind::SharedExperience, "一起收拾了阳台", 2),
            entry("c", NarrativeKind::OpenHook, "下次做巧克力布丁", 3),
            legacy,
        ];
        let select_context = |entries: &[NarrativeEntry], query: &str, history: &[ChatMessage]|
            ranked_context(entries, query, history, 0, false).first().map(|entry| entry.id.clone());
        assert_eq!(select_context(&entries, "柠檬蛋糕", &[]).as_deref(), Some("a"));
        assert!(select_context(&entries, "明天去骑车", &[]).is_none());
        assert!(select_context(&entries, "昨天一起看了电影", &[]).is_none());
        assert!(select_context(&entries, "巧克力布丁", &[]).is_none());
        assert!(select_context(&entries, "香草", &[]).is_none());
        let history = [ChatMessage::assistant("还记得我们试做的柠檬蛋糕吗？")];
        assert!(select_context(&entries, "柠檬蛋糕", &history).is_none());
    }

    #[test]
    fn private_relationship_context_does_not_cross_audiences() {
        let direct = serde_json::json!({"speaker":"user","listener":"vivian","knowledge_source":"direct"});
        assert!(eligible_turn("wechat", &direct, "vivian"));
        assert!(!eligible_turn("broadcast", &direct, "vivian"));
        assert!(!eligible_turn("cross_character", &direct, "vivian"));
        assert!(!eligible_turn("wechat", &direct, "nana"));
        assert!(!eligible_turn("wechat", &serde_json::Value::Null, "vivian"));
    }

    #[test]
    fn paraphrased_recall_respects_a_persisted_cooldown_across_sessions() {
        let mut note = entry("cake", NarrativeKind::SharedExperience, "一起试做柠檬蛋糕", 1);
        note.recall_aliases.push("酸甜烘焙".into());
        let quote = "提到那次酸甜烘焙";
        assert_eq!(ranked_context(std::slice::from_ref(&note), quote, &[], 10, false).len(), 1);
        assert!(mentions(&note, "上次酸甜烘焙挺顺利的"));
        assert!(!mentions(&note, "嗯，今天早点休息"));
        note.last_mentioned_at = Some(10);
        let persisted = serde_json::to_string(&[note]).unwrap();
        let restored: Vec<NarrativeEntry> = serde_json::from_str(&persisted).unwrap();
        let refreshed = entry("cake", NarrativeKind::SharedExperience, "烤了一块柠檬蛋糕", 1);
        let restored = merge_entries(restored, vec![refreshed], 60);
        assert!(ranked_context(&restored, quote, &[], 3 * 86_400, false).is_empty());
        assert_eq!(ranked_context(&restored, quote, &[], 3 * 86_400, true).len(), 1);
        assert_eq!(ranked_context(&restored, quote, &[], 10 + MENTION_COOLDOWN_SECS, false).len(), 1);
    }
}
