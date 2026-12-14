use chrono::{DateTime, Datelike, Local, Offset, TimeZone, Timelike, Weekday};

use crate::utils::normalize_lang;

/// Use the user's system timezone, and always include its UTC offset.
pub fn format_prompt_time(timestamp: f64) -> String {
    format_in_timezone(timestamp, &Local)
}

/// Absolute local time with an explicit UTC offset, e.g. `2026-10-31 18:39（UTC+8）`.
pub fn format_local_time(now: DateTime<Local>) -> String {
    format_prompt_time(now.timestamp() as f64)
}

/// Human-readable duration without an "ago" suffix.
///
/// Used by history gap markers and recap headers. Values are rounded to the
/// coarsest useful unit so the prompt does not spend tokens on false precision.
pub fn format_duration(seconds: f64, lang: &str) -> String {
    if !seconds.is_finite() {
        return match normalize_lang(lang) {
            "en" => "an unknown time".into(),
            "ja" => "不明な時間".into(),
            _ => "未知时间".into(),
        };
    }
    let secs = seconds.max(0.0);
    match normalize_lang(lang) {
        "en" => {
            if secs < 60.0 {
                "under a minute".into()
            } else if secs < 3600.0 {
                format!("{} min", (secs / 60.0).round().max(1.0) as u64)
            } else if secs < 86400.0 {
                let total_min = (secs / 60.0).round() as u64;
                let hours = total_min / 60;
                let mins = total_min % 60;
                if mins == 0 {
                    format!("{hours} h")
                } else {
                    format!("{hours} h {mins} min")
                }
            } else {
                let days = (secs / 86400.0).round().max(1.0) as u64;
                if days == 1 { "1 day".into() } else { format!("{days} days") }
            }
        }
        "ja" => {
            if secs < 60.0 {
                "1分未満".into()
            } else if secs < 3600.0 {
                format!("{}分", (secs / 60.0).round().max(1.0) as u64)
            } else if secs < 86400.0 {
                let total_min = (secs / 60.0).round() as u64;
                let hours = total_min / 60;
                let mins = total_min % 60;
                if mins == 0 {
                    format!("{hours}時間")
                } else {
                    format!("{hours}時間{mins}分")
                }
            } else {
                let days = (secs / 86400.0).round().max(1.0) as u64;
                format!("{days}日")
            }
        }
        _ => {
            if secs < 60.0 {
                "不到1分钟".into()
            } else if secs < 3600.0 {
                format!("{}分钟", (secs / 60.0).round().max(1.0) as u64)
            } else if secs < 86400.0 {
                let total_min = (secs / 60.0).round() as u64;
                let hours = total_min / 60;
                let mins = total_min % 60;
                if mins == 0 {
                    format!("{hours}小时")
                } else {
                    format!("{hours}小时{mins}分钟")
                }
            } else {
                let days = (secs / 86400.0).round().max(1.0) as u64;
                format!("{days}天")
            }
        }
    }
}

/// Relative age from *now*, e.g. `刚刚`, `5 分钟前`, `3 小时前`.
pub fn format_age_seconds(seconds: f64, lang: &str) -> String {
    if !seconds.is_finite() {
        return match normalize_lang(lang) {
            "en" => "at an unknown time".into(),
            "ja" => "不明な時刻".into(),
            _ => "时间未知".into(),
        };
    }
    let secs = seconds.max(0.0);
    if secs < 60.0 {
        return match normalize_lang(lang) {
            "en" => "just now".into(),
            "ja" => "たった今".into(),
            _ => "刚刚".into(),
        };
    }
    if secs < 3600.0 {
        let mins = (secs / 60.0).round().max(1.0) as u64;
        return match normalize_lang(lang) {
            "en" => format!("{mins} min ago"),
            "ja" => format!("{mins}分前"),
            _ => format!("{mins} 分钟前"),
        };
    }
    if secs < 86400.0 {
        let hours = (secs / 3600.0).round().max(1.0) as u64;
        return match normalize_lang(lang) {
            "en" => format!("{hours} h ago"),
            "ja" => format!("{hours}時間前"),
            _ => format!("{hours} 小时前"),
        };
    }
    let days = (secs / 86400.0).round().max(1.0) as u64;
    match normalize_lang(lang) {
        "en" => format!("{days} days ago"),
        "ja" => format!("{days}日前"),
        _ => format!("{days} 天前"),
    }
}

/// Softened human-like time label for casual memory recall.
///
/// Recent memories (<= 7 days) keep precise relative age; older casual memories
/// soften to natural buckets ("last week" / "last month" / "last winter") so the
/// character sounds like a friend recalling something rather than reading a DB row.
pub fn format_fuzzy_memory_age(timestamp: f64, now: DateTime<Local>, lang: &str) -> String {
    if !timestamp.is_finite() || timestamp <= 0.0 {
        return unknown_time(lang);
    }
    let Some(ts) = Local.timestamp_opt(timestamp as i64, 0).single() else {
        return format_timestamp_age(timestamp, now, lang);
    };
    let days = (now.date_naive() - ts.date_naive()).num_days();
    if days <= 7 {
        return format_timestamp_age(timestamp, now, lang);
    }
    let same_year = ts.year() == now.year();
    let prev_year = ts.year() + 1 == now.year();
    match normalize_lang(lang) {
        "en" => {
            if days <= 14 { "last week".into() }
            else if days <= 28 { "a couple weeks ago".into() }
            else if days <= 50 { "about a month ago".into() }
            else if days <= 180 { "a few months ago".into() }
            else if prev_year { format!("last {}", season_name(ts.month(), "en")) }
            else if same_year { "earlier this year".into() }
            else { format!("back in {}", ts.year()) }
        }
        "ja" => {
            if days <= 14 { "先週ごろ".into() }
            else if days <= 28 { "二、三週間前".into() }
            else if days <= 50 { "先月ごろ".into() }
            else if days <= 180 { "数か月前".into() }
            else if prev_year { format!("去年の{}", season_name(ts.month(), "ja")) }
            else if same_year { "今年の初めごろ".into() }
            else { format!("{}年ごろ", ts.year()) }
        }
        _ => {
            if days <= 14 { "上星期".into() }
            else if days <= 28 { "前阵子".into() }
            else if days <= 50 { "上个月左右".into() }
            else if days <= 180 { "几个月前".into() }
            else if prev_year { format!("去年{}", season_name(ts.month(), "zh")) }
            else if same_year { "今年早些时候".into() }
            else { format!("{}年那会儿", ts.year()) }
        }
    }
}

/// Detect whether a stored memory contains relative time words ("tomorrow", "today",
/// "next week", etc.) that can silently drift once the memory crosses into a later day.
pub fn has_relative_time_deixis(text: &str) -> bool {
    const ZH_CUES: &[&str] = &[
        "今天", "今日", "今晚", "明天", "明日", "明早", "明晚", "后天",
        "昨天", "昨日", "昨晚", "前天", "下周", "下星期", "本周", "这周", "周末", "刚才",
    ];
    if ZH_CUES.iter().any(|cue| text.contains(cue)) {
        return true;
    }
    const JA_CUES: &[&str] = &[
        "今日", "今夜", "明日", "明後日", "昨日", "昨夜", "来週", "今週", "週末", "さっき",
    ];
    if JA_CUES.iter().any(|cue| text.contains(cue)) {
        return true;
    }
    let lower = text.to_ascii_lowercase();
    const EN_CUES: &[&str] = &[
        "today", "tonight", "tomorrow", "yesterday", "next week", "this week", "this weekend",
    ];
    EN_CUES.iter().any(|cue| lower.contains(cue))
}

/// Short calendar date anchor for pinning drifted relative time words (e.g. `11月25日` / `Nov 25`).
pub fn format_short_date(timestamp: f64, lang: &str) -> Option<String> {
    if !timestamp.is_finite() || timestamp <= 0.0 {
        return None;
    }
    let dt = DateTime::from_timestamp(timestamp as i64, 0)?.with_timezone(&Local);
    Some(match normalize_lang(lang) {
        "en" => dt.format("%b %-d").to_string(),
        "ja" => format!("{}月{}日", dt.month(), dt.day()),
        _ => format!("{}月{}日", dt.month(), dt.day()),
    })
}

/// Relative age of a timestamp with local date & time-of-day context.
///
/// - Same day: adds natural time-of-day anchor + clock + relative age (`今天早上 09:15（3 小时前）`).
/// - Yesterday / 2 days ago: merges time-of-day (`昨晚 23:10` / `昨天早上 08:30`); only appends
///   `(X h ago)` when `< 24h`, avoiding redundant `昨天 08:00（1 天前）`.
/// - 3..=7 days: adds weekday anchor (`2026-11-27 周五（4 天前）`) without noisy minute precision.
/// - > 7 days: `YYYY-MM-DD（N 天前）` without minute precision.
pub fn format_relative_age_at(timestamp: DateTime<Local>, now: DateTime<Local>, lang: &str) -> String {
    let age = (now - timestamp).num_seconds().max(0) as f64;
    let age_text = format_age_seconds(age, lang);
    let period = time_of_day_label(timestamp.hour(), lang);
    if timestamp.date_naive() == now.date_naive() {
        return match normalize_lang(lang) {
            "en" => format!("today {period} {} ({age_text})", timestamp.format("%H:%M")),
            "ja" => format!("今日{period} {}（{age_text}）", timestamp.format("%H:%M")),
            _ => format!("今天{period} {}（{age_text}）", timestamp.format("%H:%M")),
        };
    }
    let days = (now.date_naive() - timestamp.date_naive()).num_days();
    if days == 1 || days == 2 {
        let day_period = match (normalize_lang(lang), days, timestamp.hour()) {
            ("zh", 1, 18..=23) => "昨晚".to_string(),
            ("zh", 1, _) => format!("昨天{period}"),
            ("zh", 2, 18..=23) => "前晚".to_string(),
            ("zh", 2, _) => format!("前天{period}"),
            ("ja", 1, 18..=23) => "昨夜".to_string(),
            ("ja", 1, _) => format!("昨日{period}"),
            ("ja", 2, _) => format!("一昨日{period}"),
            (_, 1, 18..=23) => "last night".to_string(),
            (_, 1, _) => format!("yesterday {period}"),
            (_, _, _) => format!("two days ago {period}"),
        };
        if age < 86400.0 {
            return match normalize_lang(lang) {
                "en" => format!("{day_period} {} ({age_text})", timestamp.format("%H:%M")),
                "ja" => format!("{day_period} {}（{age_text}）", timestamp.format("%H:%M")),
                _ => format!("{day_period} {}（{age_text}）", timestamp.format("%H:%M")),
            };
        }
        return format!("{day_period} {}", timestamp.format("%H:%M"));
    }
    if (3..=7).contains(&days) {
        let wd = weekday_label(timestamp.weekday(), lang);
        return match normalize_lang(lang) {
            "en" => format!("{} {wd} ({age_text})", timestamp.format("%Y-%m-%d")),
            "ja" => format!("{}（{wd}・{age_text}）", timestamp.format("%Y-%m-%d")),
            _ => format!("{} {wd}（{age_text}）", timestamp.format("%Y-%m-%d")),
        };
    }
    match normalize_lang(lang) {
        "en" => format!("{} ({age_text})", timestamp.format("%Y-%m-%d")),
        "ja" => format!("{}（{age_text}）", timestamp.format("%Y-%m-%d")),
        _ => format!("{}（{age_text}）", timestamp.format("%Y-%m-%d")),
    }
}

fn time_of_day_label(hour: u32, lang: &str) -> &'static str {
    match normalize_lang(lang) {
        "en" => match hour {
            0..=4 => "late night",
            5..=8 => "early morning",
            9..=11 => "morning",
            12..=13 => "noon",
            14..=17 => "afternoon",
            18..=21 => "evening",
            _ => "night",
        },
        "ja" => match hour {
            0..=4 => "深夜",
            5..=8 => "朝",
            9..=11 => "午前",
            12..=13 => "昼",
            14..=17 => "午後",
            18..=21 => "夜",
            _ => "深夜",
        },
        _ => match hour {
            0..=4 => "凌晨",
            5..=8 => "早上",
            9..=11 => "上午",
            12..=13 => "中午",
            14..=17 => "下午",
            18..=19 => "傍晚",
            20..=22 => "晚上",
            _ => "深夜",
        },
    }
}

fn weekday_label(wd: Weekday, lang: &str) -> &'static str {
    match normalize_lang(lang) {
        "en" => match wd {
            Weekday::Mon => "Mon", Weekday::Tue => "Tue", Weekday::Wed => "Wed",
            Weekday::Thu => "Thu", Weekday::Fri => "Fri", Weekday::Sat => "Sat", Weekday::Sun => "Sun",
        },
        "ja" => match wd {
            Weekday::Mon => "月", Weekday::Tue => "火", Weekday::Wed => "水",
            Weekday::Thu => "木", Weekday::Fri => "金", Weekday::Sat => "土", Weekday::Sun => "日",
        },
        _ => match wd {
            Weekday::Mon => "周一", Weekday::Tue => "周二", Weekday::Wed => "周三",
            Weekday::Thu => "周四", Weekday::Fri => "周五", Weekday::Sat => "周六", Weekday::Sun => "周日",
        },
    }
}

fn season_name(month: u32, lang: &str) -> &'static str {
    match normalize_lang(lang) {
        "en" => match month { 3..=5 => "spring", 6..=8 => "summer", 9..=11 => "autumn", _ => "winter" },
        "ja" => match month { 3..=5 => "春", 6..=8 => "夏", 9..=11 => "秋", _ => "冬" },
        _ => match month { 3..=5 => "春天", 6..=8 => "夏天", 9..=11 => "秋天", _ => "冬天" },
    }
}

/// Unix 秒时间戳 → 相对年龄标签，无效时间戳返回本地化的"时间不详"。
///
/// 记忆召回是唯一需要从裸 `f64` 生成时间标签的地方（存档与对话历史直接持有
/// `DateTime`）。集中在这里，日界判据才不会在不同模块之间漂移。
pub fn format_timestamp_age(timestamp: f64, now: DateTime<Local>, lang: &str) -> String {
    if !timestamp.is_finite() || timestamp <= 0.0 {
        return unknown_time(lang);
    }
    match DateTime::from_timestamp(timestamp as i64, 0) {
        Some(dt) => format_relative_age_at(dt.with_timezone(&Local), now, lang),
        None => unknown_time(lang),
    }
}

fn unknown_time(lang: &str) -> String {
    match normalize_lang(lang) {
        "en" => "unknown time".into(),
        "ja" => "時期不明".into(),
        _ => "时间不详".into(),
    }
}

fn format_in_timezone<T: TimeZone>(timestamp: f64, timezone: &T) -> String
where T::Offset: std::fmt::Display {
    if !timestamp.is_finite() { return "时间未知".into(); }
    chrono::DateTime::from_timestamp(timestamp as i64, 0)
        .map(|time| {
            let local = time.with_timezone(timezone);
            let seconds = local.offset().fix().local_minus_utc();
            let sign = if seconds < 0 { '-' } else { '+' };
            let hours = seconds.abs() / 3600;
            let minutes = seconds.abs() % 3600 / 60;
            let offset = if minutes == 0 { format!("{sign}{hours}") }
                else { format!("{sign}{hours}:{minutes:02}") };
            format!("{}（UTC{}）", local.format("%Y-%m-%d %H:%M"), offset)
        })
        .unwrap_or_else(|| "时间未知".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn timestamps_include_local_date_and_offset() {
        let china = chrono::FixedOffset::east_opt(8 * 3600).unwrap();
        assert_eq!(format_in_timezone(1791430800., &china), "2026-10-08 11:40（UTC+8）");
        let west = chrono::FixedOffset::west_opt(7 * 3600).unwrap();
        assert_eq!(format_in_timezone(1791430800., &west), "2026-10-07 20:40（UTC-7）");
        let half_hour = chrono::FixedOffset::east_opt(5 * 3600 + 30 * 60).unwrap();
        assert_eq!(format_in_timezone(1791430800., &half_hour), "2026-10-08 09:10（UTC+5:30）");
        assert_eq!(format_in_timezone(f64::NAN, &china), "时间未知");
    }

    #[test] fn duration_and_age_use_human_units() {
        assert_eq!(format_duration(30., "zh"), "不到1分钟");
        assert_eq!(format_duration(90., "zh"), "2分钟");
        assert_eq!(format_duration(2. * 3600. + 17. * 60., "zh"), "2小时17分钟");
        assert_eq!(format_duration(2. * 86400., "zh"), "2天");
        assert_eq!(format_age_seconds(30., "zh"), "刚刚");
        assert_eq!(format_age_seconds(300., "zh"), "5 分钟前");
        assert_eq!(format_age_seconds(7200., "zh"), "2 小时前");
        assert_eq!(format_age_seconds(30., "en"), "just now");
        assert_eq!(format_age_seconds(300., "ja"), "5分前");
    }

    #[test] fn relative_age_keeps_date_anchor_across_day_boundary() {
        let now = Local.with_ymd_and_hms(2026, 12, 5, 14, 0, 0).single().unwrap();
        let same_day = format_relative_age_at(now - chrono::Duration::minutes(5), now, "zh");
        assert!(same_day.contains("今天") && same_day.contains("5 分钟前"), "{same_day}");
        let two_days_daytime = format_relative_age_at(
            Local.with_ymd_and_hms(2026, 12, 3, 14, 0, 0).single().unwrap(), now, "zh");
        assert!(two_days_daytime.starts_with("前天"), "{two_days_daytime}");
        let two_days_evening = format_relative_age_at(
            Local.with_ymd_and_hms(2026, 12, 3, 20, 0, 0).single().unwrap(), now, "zh");
        assert!(two_days_evening.starts_with("前晚"), "{two_days_evening}");
    }

    #[test] fn raw_timestamps_share_the_same_boundary_and_language() {
        let now = Local.with_ymd_and_hms(2026, 12, 5, 14, 0, 0).single().unwrap();
        let ts = (now - chrono::Duration::hours(3)).timestamp() as f64;
        assert!(format_timestamp_age(ts, now, "zh").contains("3 小时前"));
        assert!(format_timestamp_age(ts, now, "en").contains("3 h ago"));
        assert!(format_timestamp_age(ts, now, "ja").contains("3時間前"));
        assert_eq!(format_timestamp_age(0.0, now, "zh"), "时间不详");
        assert_eq!(format_timestamp_age(f64::NAN, now, "en"), "unknown time");
        // 昨天白天与昨晚各自落在对应的日期锚点上，而不是只给小时数。
        let yesterday_day = Local.with_ymd_and_hms(2026, 12, 4, 14, 0, 0).single().unwrap().timestamp() as f64;
        let day_label = format_timestamp_age(yesterday_day, now, "zh");
        assert!(day_label.starts_with("昨天"), "{day_label}");
        let yesterday_evening = Local.with_ymd_and_hms(2026, 12, 4, 20, 0, 0).single().unwrap().timestamp() as f64;
        let evening_label = format_timestamp_age(yesterday_evening, now, "zh");
        assert!(evening_label.starts_with("昨晚"), "{evening_label}");
    }
}
