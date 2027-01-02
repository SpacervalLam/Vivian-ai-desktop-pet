//! Explicit refusals are a brake, never a positive intent detector. Conditional
//! requests and hypotheticals need conversation context and go to the model.

/// 子句由此切开：中英标点与换行。
const CLAUSE_SEPARATORS: &[char] = &['，', '。', '！', '？', ',', '.', '!', '?', '；', ';', '\n'];

/// 子句开头出现即表示「不要求动手」的否定标记。
const NEGATIVE_WITHHOLDING: &[&str] = &[
    "别", "不要", "不用", "不必", "无需", "没必要", "先不", "先别", "不想", "甭", "勿",
    "don't", "do not", "no need", "without",
    "やめて", "しないで", "いらない", "要らない", "やらないで",
];

/// 「别」开头的非拒绝复合词。
const NON_WITHHOLDING_PREFIXES: &[&str] = &[
    "别忘", "别人", "别的", "别处", "别样", "别家", "别说是", "别看我这样", "别致",
];

/// 礼貌词/主语前缀，剥离后再做拒绝词检测（覆盖「你别截屏」「请不要搜」「please don't」）。
const LEADING_FILLERS: &[&str] = &[
    "请你", "请先", "请", "你先", "你", "先", "麻烦你", "麻烦", "暂时",
    "please ", "actually ", "just ", "hey ",
];

/// A host wake-up note or a vocative is not an affirmative clause in
/// “@Pet, don't do that”. Keep the original message intact for the model.
pub(crate) fn human_clause<'a>(input: &'a str, context: &serde_json::Value) -> &'a str {
    let input = input.strip_prefix("（你从忙碌状态下被用户呼唤）\n").unwrap_or(input).trim();
    let Some((name, rest)) = input.split_once(['，', ',', ' ', '：', ':']) else { return input; };
    let name = name.trim_start_matches('@');
    if context["participants"].as_array().into_iter().flatten().any(|p|
        ["id", "name"].iter().any(|key| p[*key].as_str().is_some_and(|v| name.eq_ignore_ascii_case(v)))) {
        rest.trim_start_matches([' ', '，', ','])
    } else { input }
}

/// 所有子句都在明确拒绝时为真。
pub(crate) fn withheld(input: &str) -> bool {
    let mut clauses = input
        .split(CLAUSE_SEPARATORS)
        .map(str::trim)
        .filter(|clause| !clause.is_empty())
        .peekable();
    clauses.peek().is_some() && clauses.all(starts_with_withholding)
}

fn strip_leading_fillers(mut s: &str) -> &str {
    loop {
        let trimmed = s.trim_start();
        if let Some(rest) = LEADING_FILLERS.iter().find_map(|p| trimmed.strip_prefix(p)) {
            s = rest;
        } else {
            return trimmed;
        }
    }
}

fn starts_with_withholding(clause: &str) -> bool {
    let lower = clause.to_lowercase();
    let core = strip_leading_fillers(&lower);
    if NON_WITHHOLDING_PREFIXES.iter().any(|p| core.starts_with(p)) {
        return false;
    }
    if NEGATIVE_WITHHOLDING.iter().any(|marker| core.starts_with(marker)) {
        return true;
    }
    // 日语句尾拒绝形式（如「スクショしないで」「検索やめて」）
    if ["しないで", "やめて", "やらないで", "いらない", "要らない"]
        .iter()
        .any(|suffix| core.ends_with(suffix))
    {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wake_up_and_names_do_not_override_refusals_or_selections() {
        let context = serde_json::json!({"participants":[{"id":"pet","name":"小蓝"}]});
        for input in ["小蓝，不要截屏", "（你从忙碌状态下被用户呼唤）\n@Pet, don't take a screenshot"] {
            assert!(withheld(human_clause(input, &context)));
        }
        assert_eq!(human_clause("小蓝，第二张", &context), "第二张");
        assert_eq!(human_clause("不用搜，看看屏幕", &context), "不用搜，看看屏幕");
    }

    #[test]
    fn plain_refusals_are_withheld() {
        for input in ["别帮我查这个", "不用帮我做", "不要换成这张", "别找了", "不想设置壁纸"] {
            assert!(withheld(input), "{input}");
        }
    }

    #[test]
    fn conditional_and_polite_forms_are_not_decided_by_prefix() {
        for input in ["假如你帮我打开文件会怎样", "如果下雨就提醒我", "要是刚才那份过期了就重新导出",
            "Would you explain how that works?", "Would you take care of it?", "もし雨なら教えて"] {
            assert!(!withheld(input), "{input}");
        }
        for input in ["请先别看我的屏幕", "你别说出这句话", "Please don't take a screenshot", "検索しないで"] {
            assert!(withheld(input), "{input}");
        }
    }

    #[test]
    fn one_live_clause_keeps_the_request() {
        for input in ["别查了，帮我关掉音乐", "不用解释。帮我把壁纸换成那张", "如果不行就算了，帮我搜一下"] {
            assert!(!withheld(input), "{input}");
        }
    }

    #[test]
    fn ordinary_requests_and_negation_inside_words_are_not_withheld() {
        for input in ["帮我查一下星芯科技", "帮我找家不错的餐厅", "换个壁纸", "搜索一下相关新闻"] {
            assert!(!withheld(input), "{input}");
        }
        // "不错" 里的 "不" 不在子句开头，不能被当否定。
        assert!(!withheld("不错啊，帮我查查"));
    }

    #[test]
    fn empty_input_is_not_withheld() {
        assert!(!withheld("   "));
    }
}
