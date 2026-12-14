//! 工具调用 Markup 泄露过滤 — 过滤模型误输出到正文中的 XML 工具调用标签。
//!
//! 支持三种形态：
//! 1. `<tool_call>...</tool_call>`
//! 2. `<seed:tool_call>...</seed:tool_call>`
//! 3. `<function>...</function>`（含嵌套标签）
//!
//! 提供非流式清理 [`strip_tool_call_markup`] 与跨 chunk 流式状态机 [`ToolLeakFilter`]。

use once_cell::sync::Lazy;
use regex::Regex;

/// 开标签模式：`<tool_call>` / `<seed:tool_call>` / `<function>`
static TOOL_OPEN_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)<(?:seed\s*:\s*)?tool_call\b[^>]*>|<function\b[^>]*>").unwrap());

/// 闭标签模式：`</tool_call>` / `</seed:tool_call>` / `</function>`
static TOOL_CLOSE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)</(?:seed\s*:\s*)?tool_call\s*>|</function\s*>").unwrap()
});

/// 成对 `<function>...</function>` 块（非贪婪匹配）
static FUNCTION_BLOCK_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?is)<function\b[^>]*>.*?</function\s*>").unwrap());

/// 成对 `<tool_call>...</tool_call>` 块
static TOOL_CALL_BLOCK_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?is)<(?:seed\s*:\s*)?tool_call\b[^>]*>.*?</(?:seed\s*:\s*)?tool_call\s*>")
        .unwrap()
});

const OMITTED_PLACEHOLDER: &str = "[tool-call markup omitted]";

/// 从完整（非流式）文本中移除工具调用 markup。
///
/// 先移除成对块，再移除所有孤立闭合标签及其之前泄露的残片。
pub fn strip_tool_call_markup(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let s = FUNCTION_BLOCK_RE.replace_all(text, "");
    let s = TOOL_CALL_BLOCK_RE.replace_all(&s, "");
    let mut rest: &str = &s;
    while let Some(m) = TOOL_CLOSE_RE.find(rest) {
        rest = &rest[m.end()..];
    }
    rest.trim().to_string()
}

/// 流式工具调用泄露过滤器（跨 chunk 状态机）。
///
/// - 正常态：透传文本并扫描开标签，缓冲尾部潜在开标签前缀
/// - 抑制态：丢弃工具调用正文并扫描闭标签，缓冲尾部潜在闭标签前缀
/// - 代码块内（```` ``` ```` / `~~~`）被抑制时，每个被抑制块仅输出一次占位符
pub struct ToolLeakFilter {
    pending: String,
    suppressing: bool,
    omitted_emitted_in_block: bool,
    fence_marker: Option<&'static str>,
    fence_line_buf: String,
    max_tail: usize,
}

impl ToolLeakFilter {
    pub fn new() -> Self {
        Self {
            pending: String::new(),
            suppressing: false,
            omitted_emitted_in_block: false,
            fence_marker: None,
            fence_line_buf: String::new(),
            max_tail: 512,
        }
    }

    /// 处理一个文本块，返回可下发给前端的文本。
    pub fn feed(&mut self, chunk: &str) -> String {
        if chunk.is_empty() {
            return String::new();
        }

        let mut text = if self.pending.is_empty() {
            chunk.to_string()
        } else {
            let mut combined = std::mem::take(&mut self.pending);
            combined.push_str(chunk);
            combined
        };

        let mut output = String::new();

        while !text.is_empty() {
            if self.suppressing {
                if let Some(m) = TOOL_CLOSE_RE.find(&text) {
                    let consumed = &text[..m.end()];
                    self.track_code_fences(consumed);
                    self.emit_omitted_once_if_fenced(&mut output);
                    self.suppressing = false;
                    self.omitted_emitted_in_block = false;
                    text = text[m.end()..].to_string();
                } else {
                    let keep = self.tag_tail_len(&text, is_close_tag_prefix);
                    if keep > 0 && keep < text.len() {
                        let split = text.len() - keep;
                        self.track_code_fences(&text[..split]);
                        self.pending = text[split..].to_string();
                    } else if keep >= text.len() {
                        self.pending = std::mem::take(&mut text);
                    } else {
                        self.track_code_fences(&text);
                    }
                    break;
                }
            } else if let Some(m) = TOOL_OPEN_RE.find(&text) {
                if m.start() > 0 {
                    let before = &text[..m.start()];
                    self.track_code_fences(before);
                    output.push_str(before);
                }
                self.suppressing = true;
                self.omitted_emitted_in_block = false;
                text = text[m.end()..].to_string();
            } else {
                let keep = self.tag_tail_len(&text, is_open_tag_prefix);
                if keep > 0 && keep < text.len() {
                    let split = text.len() - keep;
                    let safe = &text[..split];
                    self.track_code_fences(safe);
                    output.push_str(safe);
                    self.pending = text[split..].to_string();
                } else if keep >= text.len() {
                    self.pending = std::mem::take(&mut text);
                } else {
                    self.track_code_fences(&text);
                    output.push_str(&text);
                }
                break;
            }
        }

        output
    }

    /// 流结束时排空缓冲。
    pub fn flush(&mut self) -> String {
        if self.suppressing {
            self.suppressing = false;
            self.omitted_emitted_in_block = false;
            self.pending.clear();
            self.fence_marker = None;
            self.fence_line_buf.clear();
            OMITTED_PLACEHOLDER.to_string()
        } else {
            std::mem::take(&mut self.pending)
        }
    }

    fn emit_omitted_once_if_fenced(&mut self, output: &mut String) {
        if self.fence_marker.is_some() && !self.omitted_emitted_in_block {
            output.push_str(OMITTED_PLACEHOLDER);
            self.omitted_emitted_in_block = true;
        }
    }

    /// 计算尾部可能作为标签前缀的字节长度。
    fn tag_tail_len(&self, text: &str, is_prefix: fn(&str) -> bool) -> usize {
        let bytes = text.as_bytes();
        let min_start = text.len().saturating_sub(self.max_tail);
        for i in (min_start..text.len()).rev() {
            if bytes[i] == b'<' {
                let tail = &text[i..];
                if is_prefix(tail) {
                    return tail.len();
                }
            }
        }
        0
    }

    /// 跟踪 Markdown 代码围栏（```` ``` ```` 与 `~~~` 各自配对）。
    fn track_code_fences(&mut self, text: &str) {
        self.fence_line_buf.push_str(text);
        while let Some(pos) = self.fence_line_buf.find('\n') {
            let line = self.fence_line_buf[..pos].to_string();
            self.fence_line_buf.drain(..=pos);
            self.apply_fence_line(&line);
        }
    }

    fn apply_fence_line(&mut self, line: &str) {
        let stripped = line.trim_start();
        let marker = if stripped.starts_with("```") {
            Some("```")
        } else if stripped.starts_with("~~~") {
            Some("~~~")
        } else {
            None
        };
        if let Some(m) = marker {
            match self.fence_marker {
                None => self.fence_marker = Some(m),
                Some(open) if open == m => self.fence_marker = None,
                Some(_) => {}
            }
        }
    }
}

impl Default for ToolLeakFilter {
    fn default() -> Self {
        Self::new()
    }
}

fn is_open_tag_prefix(text: &str) -> bool {
    let lower = text.to_lowercase();
    const OPEN_TAGS: &[&str] = &["<tool_call", "<seed:tool_call", "<function"];
    OPEN_TAGS
        .iter()
        .any(|tag| tag.starts_with(&lower) || lower.starts_with(tag))
}

fn is_close_tag_prefix(text: &str) -> bool {
    let lower = text.to_lowercase();
    const CLOSE_TAGS: &[&str] = &["</tool_call", "</seed:tool_call", "</function"];
    lower == "<"
        || CLOSE_TAGS
            .iter()
            .any(|tag| tag.starts_with(&lower) || lower.starts_with(tag))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_complete_tool_call_block() {
        let s = "before <tool_call>{\"name\":\"recall\"}</tool_call> after";
        assert_eq!(strip_tool_call_markup(s), "before  after");
    }

    #[test]
    fn strip_seed_tool_call_block() {
        let s = "before <seed:tool_call>content</seed:tool_call> after";
        assert_eq!(strip_tool_call_markup(s), "before  after");
    }

    #[test]
    fn strip_function_block() {
        let s = "before <function><name>recall_memory</name><parameter name=\"q\">test</parameter></function> after";
        assert_eq!(strip_tool_call_markup(s), "before  after");
    }

    #[test]
    fn strip_dangling_close_single_and_multiple() {
        assert_eq!(
            strip_tool_call_markup("leaked content</tool_call>real answer"),
            "real answer"
        );
        assert_eq!(
            strip_tool_call_markup("first</tool_call>second</function>clean"),
            "clean"
        );
    }

    #[test]
    fn strip_clean_passthrough() {
        assert_eq!(strip_tool_call_markup("普通回复"), "普通回复");
        assert_eq!(strip_tool_call_markup(""), "");
    }

    #[test]
    fn filter_feed_complete_and_cross_chunk() {
        let mut f = ToolLeakFilter::new();
        assert_eq!(f.feed("before <tool_"), "before ");
        assert_eq!(f.feed("call>secret</tool_call> after"), " after");
        assert_eq!(f.flush(), "");
    }

    #[test]
    fn filter_feed_split_close_tag() {
        let mut f = ToolLeakFilter::new();
        assert_eq!(f.feed("<tool_call>secret"), "");
        assert_eq!(f.feed("</tool_cal"), "");
        assert_eq!(f.feed("l> done"), " done");
    }

    #[test]
    fn filter_flush_suppressing() {
        let mut f = ToolLeakFilter::new();
        f.feed("<tool_call>leaked content without close");
        assert_eq!(f.flush(), OMITTED_PLACEHOLDER);
    }

    #[test]
    fn filter_code_fence_emits_placeholder_once_and_matches_marker() {
        let mut f = ToolLeakFilter::new();
        let mut out = String::new();
        out.push_str(&f.feed("```txt\n"));
        out.push_str(&f.feed("<tool_call>part1"));
        out.push_str(&f.feed("part2"));
        out.push_str(&f.feed("~~~not-closing\n"));
        out.push_str(&f.feed("</tool_call>\n```\n"));
        out.push_str(&f.flush());
        assert_eq!(out.matches(OMITTED_PLACEHOLDER).count(), 1);
    }

    #[test]
    fn filter_seed_and_function_blocks() {
        let mut f = ToolLeakFilter::new();
        assert_eq!(f.feed("text <seed:tool_call>payload</seed:tool_call> more"), "text  more");
        assert_eq!(f.feed("x <function><name>tool</name></function> y"), "x  y");
    }
}
