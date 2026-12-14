//! 人设细节的上下文选择。
//!
//! 背景 / 兴趣 / 外观是"参考素材"，不是每轮都要念的档案。全量常驻会挤占注意力，
//! 但按关系阶段一刀切裁掉又会让熟客反而不知道她喜欢什么。这里按当前话题取几条，
//! 保留标题与末尾的约束句，输出仍按原文顺序——叙述连贯比命中顺序重要。
//!
//! 本模块零应用边界，可单独编译验证。

/// 高频功能字：单独成词只会制造假命中。
const STOP_CHARS: &str = "的了是我你他她它们吗呢吧啊这那和在不也就都而及与一个很还被把给对从到";

fn is_cjk(c: char) -> bool {
    matches!(c, '\u{3041}'..='\u{30ff}' | '\u{4e00}'..='\u{9fff}')
}

/// 中文二元组 + ASCII 词。长话题会稀释权重，调用方负责截断输入。
fn tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    for pair in chars.windows(2) {
        if pair.iter().all(|c| is_cjk(*c)) && !pair.iter().any(|c| STOP_CHARS.contains(*c)) {
            let term: String = pair.iter().collect();
            if !["です", "ます", "する", "した", "こと", "もの", "いる", "ある", "って", "から", "ので", "ため", "よう"].contains(&term.as_str()) {
                out.push(term);
            }
        }
    }
    for word in text.split(|c: char| !c.is_ascii_alphanumeric()) {
        let word = word.to_ascii_lowercase();
        if word.len() >= 2 && !["the", "and", "you", "your", "with", "what", "how", "this", "that", "is", "are", "in", "to", "of", "do", "about", "can", "it", "for", "as", "be", "on", "or", "an", "at", "by", "me", "my", "we", "he", "she", "so", "if", "they", "them"].contains(&word.as_str()) {
            out.push(word);
        }
    }
    out
}

/// 拆成 标题 / 条目 / 末尾约束句。
///
/// 没有列表符号的段落（如 background.md）按空行分条；有列表符号的段落把
/// 最后一个列表项之后的话当作约束句，它描述"怎么用这些素材"，必须常驻。
fn split_items(text: &str) -> (String, Vec<String>, String) {
    let lines: Vec<&str> = text.lines().collect();
    let last_list = lines
        .iter()
        .rposition(|line| {
            let t = line.trim();
            t.starts_with("- ") || t.starts_with("* ")
        });

    let mut header: Vec<String> = Vec::new();
    let mut items: Vec<String> = Vec::new();
    let mut tail: Vec<String> = Vec::new();
    let mut current: Option<String> = None;
    let mut seen_item = false;

    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            // 散文段落靠空行分条；列表项之间通常没有空行，此时 current 已在
            // 下一个 `- ` 处收口，这里再从空行收一次也不会重复。
            if let Some(c) = current.take() {
                items.push(c);
            }
            continue;
        }
        if trimmed.starts_with('#') {
            header.push((*line).to_string());
            continue;
        }
        if let Some(last) = last_list {
            if index > last {
                tail.push((*line).to_string());
                continue;
            }
        }
        let is_list = trimmed.starts_with("- ") || trimmed.starts_with("* ");
        if is_list {
            if let Some(c) = current.take() {
                items.push(c);
            }
            current = Some((*line).to_string());
            seen_item = true;
        } else if !seen_item && (trimmed.ends_with('：') || trimmed.ends_with(':')) {
            // 列表前的引语是"怎么用这些素材"，跟着标题常驻。
            header.push((*line).to_string());
        } else if let Some(c) = current.as_mut() {
            c.push('\n');
            c.push_str(line);
        } else {
            current = Some((*line).to_string());
            seen_item = true;
        }
    }
    if let Some(c) = current.take() {
        items.push(c);
    }
    (header.join("\n"), items, tail.join("\n"))
}

/// 按话题挑出要注入的条目。
///
/// 只取命中条目。身份和基本性格由稳定角色卡提供。
pub fn select_focused_lines(text: &str, topic: &str, stage: u8) -> String {
    let (header, items, tail) = split_items(text);

    let topic_tokens: std::collections::HashSet<_> = tokens(topic).into_iter().collect();
    let max_keep = if stage >= 3 { 2 } else { 3 };

    let mut scored: Vec<(usize, usize)> = items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let item_tokens = tokens(item);
            let hits = topic_tokens
                .iter()
                .filter(|token| item_tokens.contains(token))
                .count();
            (index, hits)
        })
        .collect();
    scored.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));

    let mut chosen: Vec<usize> = scored.into_iter().take_while(|(_, hits)| *hits > 0)
        .take(max_keep).map(|(i, _)| i).collect();
    if chosen.is_empty() {
        return String::new();
    }
    chosen.sort_unstable();

    let mut parts = Vec::new();
    if !header.trim().is_empty() {
        parts.push(header);
    }
    parts.extend(chosen.into_iter().map(|i| items[i].clone()));
    if !tail.trim().is_empty() {
        parts.push(tail);
    }
    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const INTERESTS: &str = "# Vivian · Interests\n\n- **游戏与机制**：喜欢操作有反馈、规则能玩出花样的设计；卡关时关心究竟哪一步卡住。\n- **番剧与角色**：动作场面让你来劲，也容易被角色闲聊里暴露的小心思吸引。\n- **二创与网络文化**：喜欢认真做的离谱东西、意料之外的剪辑和评论里的歪理。\n- **音乐与杂知识**：动漫主题曲、V家曲、热歌和纯音乐都可能喜欢。\n\n兴趣决定你容易注意到什么，不是热词清单。";

    #[test]
    fn first_contact_uses_matching_details_only() {
        let out = select_focused_lines(INTERESTS, "游戏", 0);
        assert!(out.contains("游戏与机制"));
        assert_eq!(out.matches("- **").count(), 1);
    }

    #[test]
    fn matched_detail_keeps_its_constraint() {
        let out = select_focused_lines(INTERESTS, "今天聊游戏", 1);
        assert!(out.contains("游戏与机制"), "{out}");
        assert!(out.contains("兴趣决定你容易注意到什么"), "{out}");
        assert_eq!(out.matches("- **").count(), 1);
    }

    #[test]
    fn close_stage_narrows_to_two() {
        let out = select_focused_lines(INTERESTS, "游戏 番剧 音乐", 4);
        assert_eq!(out.matches("- **").count(), 2);
        assert!(out.contains("不是热词清单"), "{out}");
    }

    #[test]
    fn no_match_omits_even_short_sections_and_headings() {
        assert!(select_focused_lines(INTERESTS, "量子引力", 2).is_empty());
        assert!(select_focused_lines("# Background\n\nYou like jazz.", "what do you think?", 0).is_empty());
        assert!(select_focused_lines("# 興味\n\nアニメが好き。", "アニメ", 0).contains("アニメ"));
    }

    #[test]
    fn prose_paragraphs_are_split_on_blank_lines() {
        let text = "# Background\n\n第一段讲桌面叙事环境。\n\n第二段讲B站游戏番剧。\n\n第三段讲没有预写身世。\n";
        let out = select_focused_lines(text, "番剧", 4);
        assert_eq!(out.matches('。').count(), 1);
        assert!(out.contains("# Background"));
    }
}
