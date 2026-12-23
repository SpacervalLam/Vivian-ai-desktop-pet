//! Calendar dates for extracted facts. Evidence always retains the original words.
use super::types::MemoryItem;
use chrono::{DateTime, Datelike, Local, NaiveDate};
use serde_json::{json, Value};

pub fn local_time(seconds: f64) -> Option<DateTime<Local>> {
    if !seconds.is_finite() || seconds <= 0.0 {
        return None;
    }
    DateTime::from_timestamp_millis((seconds * 1000.0) as i64).map(|t| t.with_timezone(&Local))
}

pub fn source_date(item: &MemoryItem) -> Option<NaiveDate> {
    local_time(
        item.metadata["source_timestamp"]
            .as_f64()
            .unwrap_or(item.timestamp),
    )
    .map(|t| t.date_naive())
}

// A tool call may refer to an older conversation. Ask for the actual date
// without rejecting recurring preferences or named works.
pub fn needs_rewrite(text: &str) -> bool {
    let mut plain = String::new();
    let mut rest = text.trim();
    while let Some((before, title)) = rest.split_once('《') {
        let Some((_, after)) = title.split_once('》') else {
            break;
        };
        plain.push_str(before);
        rest = after;
    }
    plain.push_str(rest);
    let lower = plain.to_ascii_lowercase();
    lower.starts_with(['你', '我'])
        || ["you ", "i ", "あなたは", "私は"]
            .iter()
            .any(|p| lower.starts_with(p))
        || [
            "今天",
            "今晚",
            "明天",
            "明早",
            "明晚",
            "后天",
            "昨天",
            "昨晚",
            "前天",
            "下周",
            "上周",
            "这周",
            "本周",
            "下星期",
            "来週",
            "今週",
            "明日",
            "昨日",
            "今日",
            "明後日",
            "next week",
            "last week",
            "this week",
        ]
        .iter()
        .any(|p| lower.contains(p))
        || lower
            .split(|c: char| !c.is_ascii_alphabetic())
            .any(|word| matches!(word, "tomorrow" | "today" | "tonight" | "yesterday"))
}

// A conservative fallback for old companion-narrated reports and model output.
// Keep quoted works and literal evidence intact.
pub fn normalize(text: &str, meta: &mut Value, day: NaiveDate) -> String {
    let mut result = text.trim().to_owned();
    if meta["subject"] == "self" {
        if let Some(rest) = result.strip_prefix('我').filter(|s| !s.starts_with('们')) {
            result = format!("桌宠{rest}");
        }
    }
    if meta["subject"] == "user" {
        if meta["source_quote"].as_str() == Some(text) {
            if let Some(rest) = result.strip_prefix('我').filter(|s| !s.starts_with('们')) {
                result = format!("用户{rest}");
            }
        }
        for prefix in ["我记得你说你", "你说你", "我记得你", "你说", "你"] {
            if let Some(rest) = result.strip_prefix(prefix) {
                if !rest.starts_with(['们', '好']) {
                    result = format!("用户{rest}");
                }
                break;
            }
        }
    }
    let mut date = None;
    let mut out = String::new();
    let mut rest = result.as_str();
    while !rest.is_empty() {
        if let Some((_, tail)) = rest.strip_prefix('《').and_then(|s| s.split_once('》')) {
            out.push_str(&rest[..rest.len() - tail.len()]);
            rest = tail;
            continue;
        }
        if let Some((len, d)) = weekday_date(rest, day) {
            date.get_or_insert(d);
            out.push_str(&d.to_string());
            rest = &rest[len..];
            continue;
        }
        const CUES: [(&str, i64, &str); 16] = [
            ("大前天", -3, ""),
            ("前天", -2, ""),
            ("昨天", -1, ""),
            ("昨晚", -1, "晚上"),
            ("今天", 0, ""),
            ("今日", 0, ""),
            ("昨日", -1, ""),
            ("明後日", 2, ""),
            ("明日", 1, ""),
            ("今晚", 0, "晚上"),
            ("今早", 0, "早上"),
            ("明天", 1, ""),
            ("明早", 1, "早上"),
            ("明晚", 1, "晚上"),
            ("大后天", 3, ""),
            ("后天", 2, ""),
        ];
        if let Some((cue, delta, part)) = CUES.into_iter().find(|(cue, _, _)| rest.starts_with(cue))
        {
            let Some(d) = day.checked_add_signed(chrono::Duration::days(delta)) else {
                return result;
            };
            date.get_or_insert(d);
            out.push_str(&format!("{d}{part}"));
            rest = &rest[cue.len()..];
        } else {
            let ch = rest.chars().next().unwrap();
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    if let Some(d) = date {
        if meta["subject"] == "user"
            && out.starts_with("用户")
            && (meta["event_state"].is_null() || meta["event_state"] == "planned")
            && !["取消", "没去", "不去", "不打算", "不准备", "未能", "已经"]
                .iter()
                .any(|s| out.contains(s))
            && ["要去", "打算", "计划", "准备去"]
                .iter()
                .any(|cue| out.contains(cue))
        {
            meta["event_state"] = json!("planned");
            meta["event_date"] = json!(d);
            out = format!("用户在{day}表示，{}", &out["用户".len()..]);
        }
    }
    out
}

fn weekday_date(text: &str, day: NaiveDate) -> Option<(usize, NaiveDate)> {
    let (prefix, weeks) = [
        ("下周", 1),
        ("下星期", 1),
        ("上周", -1),
        ("上星期", -1),
        ("本周", 0),
        ("这周", 0),
        ("这星期", 0),
    ]
    .into_iter()
    .find(|(prefix, _)| text.starts_with(prefix))?;
    let ch = text[prefix.len()..].chars().next()?;
    let weekday = "一二三四五六日天".chars().position(|c| c == ch)?.min(6) as i64;
    let delta = weeks * 7 + weekday - i64::from(day.weekday().num_days_from_monday());
    Some((
        prefix.len() + ch.len_utf8(),
        day.checked_add_signed(chrono::Duration::days(delta))?,
    ))
}

pub fn upgrade_report(item: &mut MemoryItem) -> bool {
    if item.consolidated
        || item.metadata["source"] != "dialogue_extraction"
        || item.metadata["subject"] != "user"
        || !super::companion_policy::is_durable_fact(item)
        || !item.content.starts_with("你说你")
        || !item.metadata["source_timestamp"].is_number()
    {
        return false;
    }
    let Some(day) = source_date(item) else {
        return false;
    };
    let revised = normalize(&item.content, &mut item.metadata, day);
    if revised == item.content {
        return false;
    }
    for hook in &mut item.open_hooks {
        hook.condition = normalize(&hook.condition, &mut item.metadata.clone(), day);
    }
    item.content = revised;
    item.metadata["description"] = json!(item.content);
    true
}

pub fn overdue(meta: &Value, today: NaiveDate) -> bool {
    meta["event_state"] == "planned"
        && meta["event_date"]
            .as_str()
            .and_then(|d| d.parse::<NaiveDate>().ok())
            .is_some_and(|d| d < today)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::types::Granularity;
    use chrono::TimeZone;

    #[test]
    fn manual_facts_require_anchors_but_allow_titles_and_recurring_preferences() {
        assert!(needs_rewrite("你说你明天看电影"));
        assert!(needs_rewrite("The user plans to go tomorrow."));
        assert!(!needs_rewrite("用户喜欢周末看《明天》"));
        assert!(!needs_rewrite("用户计划于2027-01-01看电影"));
        let mut meta = json!({"subject":"user","source_quote":"我下周一去看电影"});
        assert_eq!(
            normalize("我下周一去看电影", &mut meta, "2026-12-31".parse().unwrap()),
            "用户2027-01-04去看电影"
        );
    }

    #[test]
    fn legacy_upgrade_uses_original_day_and_is_idempotent() {
        let mut item = MemoryItem::new("你说你明天要去看《明天》".into(), Granularity::Turn, 0.7);
        item.memory_type = "long_term".into();
        item.metadata = json!({"record_kind":"fact","source":"dialogue_extraction",
            "subject":"user","source_quote":"我明天要去看《明天》"});
        assert!(!upgrade_report(&mut item));
        item.metadata["source_timestamp"] = json!(Local
            .with_ymd_and_hms(2024, 2, 28, 23, 59, 59)
            .unwrap()
            .timestamp());
        assert!(upgrade_report(&mut item));
        assert_eq!(
            item.content,
            "用户在2024-02-28表示，2024-02-29要去看《明天》"
        );
        assert_eq!(item.metadata["source_quote"], "我明天要去看《明天》");
        assert_eq!(item.metadata["event_date"], "2024-02-29");
        assert!(!upgrade_report(&mut item));
    }

    #[test]
    fn cancelled_plan_is_not_pending_and_relative_days_preserve_time_of_day() {
        let day = "2026-01-01".parse().unwrap();
        let mut meta = json!({"subject":"user","event_state":"cancelled"});
        assert_eq!(
            normalize("用户昨晚取消了明早的计划", &mut meta, day),
            "用户2025-12-31晚上取消了2026-01-02早上的计划"
        );
        assert_eq!(meta["event_state"], "cancelled");
        assert!(!overdue(&meta, day));
    }
}
