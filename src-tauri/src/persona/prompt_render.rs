//! 人设 Prompt 渲染器 — 唯一的人设文本生成入口
//!
//! 职责：按五层架构渲染 prompt 文本：
//! - Framework（所有角色共享，只读）：由 prompt_modules.rs 直接 include_str
//! - Character（用户可编辑）：本模块负责从 characters/{id}/ 目录加载出厂内容，
//!   并用 PersonaConfig 中的用户覆盖字段做替换
//! - Advanced（半开放配置）：由 PersonaConfig.performance_rules/style_preset 控制
//! - Runtime（程序动态注入）：由 Pipeline 各 step 在运行时填充

use once_cell::sync::Lazy;
use regex::Regex;

use super::schemas::{PersonaConfig, SceneMode};
use crate::types::response::ChatMessage;

// ============================================================================
// Character 段落文件路径映射
// ============================================================================

/// Character 可编辑段落标识
///
/// 注：`CanonQuotes` / `PersonaConfig` 为出厂常驻段落，不可用户编辑——
/// `CanonQuotes` 是语气基准，`PersonaConfig` 是结构化人格骨架（底层+顶层），
/// 编辑它们会破坏角色一致性。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CharacterSection {
    Identity,
    Personality,
    Background,
    Interests,
    Appearance,
    Speech,
    /// 经典台词摘录：作为语气基准常驻注入，不可用户编辑
    CanonQuotes,
    Relationships,
    Examples,
    /// 结构化人格配置（`【PERSONA_CONFIG】` + `【PERSONA_RULES】`）
    PersonaConfig,
}

impl CharacterSection {
    pub fn as_key(&self) -> &'static str {
        match self {
            CharacterSection::Identity => "identity",
            CharacterSection::Personality => "personality",
            CharacterSection::Background => "background",
            CharacterSection::Interests => "interests",
            CharacterSection::Appearance => "appearance",
            CharacterSection::Speech => "speech",
            CharacterSection::CanonQuotes => "canon_quotes",
            CharacterSection::Relationships => "relationships",
            CharacterSection::Examples => "examples",
            CharacterSection::PersonaConfig => "persona_config",
        }
    }

    /// 用户可编辑的段落列表（CanonQuotes 不在其中，因为它是语气基准）
    pub fn all() -> &'static [CharacterSection] {
        &[
            CharacterSection::Identity,
            CharacterSection::Personality,
            CharacterSection::Background,
            CharacterSection::Interests,
            CharacterSection::Appearance,
            CharacterSection::Speech,
            CharacterSection::Relationships,
            CharacterSection::Examples,
        ]
    }

    pub fn heading_title(&self) -> &'static str {
        match self {
            CharacterSection::Identity => "Identity",
            CharacterSection::Personality => "Personality",
            CharacterSection::Background => "Background",
            CharacterSection::Interests => "Interests",
            CharacterSection::Appearance => "Appearance",
            CharacterSection::Speech => "Speech Style",
            CharacterSection::CanonQuotes => "Canon Quotes",
            CharacterSection::Relationships => "Relationships",
            CharacterSection::Examples => "Examples",
            CharacterSection::PersonaConfig => "Persona Config",
        }
    }
}

pub fn strip_heading(text: &str) -> String {
    if let Some(rest) = text.strip_prefix("# ") {
        if let Some(newline_pos) = rest.find('\n') {
            let body = &rest[newline_pos + 1..];
            return body.trim_start_matches('\n').to_string();
        }
        return String::new();
    }
    text.to_string()
}

pub fn prepend_heading(name: &str, section: CharacterSection, body: &str) -> String {
    let heading = format!("# {} · {}", name, section.heading_title());
    if body.trim().is_empty() {
        heading
    } else {
        format!("{}\n\n{}", heading, body)
    }
}

fn prepend_heading_localized(name: &str, section: CharacterSection, body: &str, lang: &str) -> String {
    use CharacterSection::*;
    let title = match crate::pipeline::prompt_templates::language(lang) {
        "en" => section.heading_title(),
        "ja" => match section { Identity=>"身元",Personality=>"性格",Background=>"背景",Interests=>"興味",Appearance=>"外見",Speech=>"話し方",CanonQuotes=>"台詞資料",Relationships=>"関係",Examples=>"表現例",PersonaConfig=>"人格設定" },
        _ => match section { Identity=>"身份",Personality=>"性格",Background=>"背景",Interests=>"兴趣",Appearance=>"外观",Speech=>"说话方式",CanonQuotes=>"台词参考",Relationships=>"关系",Examples=>"表达示例",PersonaConfig=>"人格配置" },
    };
    format!("# {name} · {title}\n\n{body}")
}

/// 获取单个出厂段落文本：内容一律来自已安装的角色包，没有包时为空。
pub fn default_section_for(name: &str, section: CharacterSection) -> std::sync::Arc<str> {
    crate::character_packages::section(name, section.as_key(), "zh").unwrap_or_default()
}

pub fn localized_section_for(name: &str, section: CharacterSection, lang: &str) -> std::sync::Arc<str> {
    crate::character_packages::section(name, section.as_key(), crate::pipeline::prompt_templates::language(lang))
        .unwrap_or_else(|| default_section_for(name, section))
}

/// 用户覆盖字段名 → 段落映射
///
/// CanonQuotes / PersonaConfig 无用户覆盖字段——它们作为出厂常驻骨架，不可编辑
fn user_override_for<'a>(config: &'a PersonaConfig, section: CharacterSection) -> &'a str {
    match section {
        CharacterSection::Identity => &config.role_definition,
        CharacterSection::Personality => &config.personality_definition,
        CharacterSection::Background => &config.background_definition,
        CharacterSection::Interests => &config.interests_definition,
        CharacterSection::Appearance => &config.appearance_definition,
        CharacterSection::Speech => &config.speech_definition,
        CharacterSection::Relationships => &config.relationships_definition,
        CharacterSection::Examples => "",
        CharacterSection::CanonQuotes => "",
        CharacterSection::PersonaConfig => "",
    }
}

/// 同伴标记：`<!-- peer:<id> -->`。
///
/// 人设文本里凡是只对某个具体角色成立的内容（关系条目、与她的示例对话、
/// 只在她在场时才成立的称呼或语气规则），都在行尾或独立一行打上该标记。
/// 渲染时按“该角色是否已入住”整块保留或丢弃，标记本身永远不进入提示词；
/// 因此人设保持陈述句，不需要写成“如果她在桌面上……”这种条件句。
const PEER_TAG_OPEN: &str = "<!-- peer:";
const PEER_TAG_CLOSE: &str = "-->";

/// 该角色是否已入住（已导入并成功构建 Brain）。
///
/// 与 [`crate::character_packages::relationship_context`] 的 `initialized` 同口径：
/// 只看是否已导入，不看此刻是否在线——关系文本属于背景，不应随挂机状态忽隐忽现。
fn peer_present(id: &str) -> bool {
    crate::character_registry::get_brain(id).is_some()
}

/// 解析一行里的同伴标记，返回（角色 id，剥掉标记后的文本）。
fn split_peer_tag(line: &str) -> Option<(&str, String)> {
    let start = line.find(PEER_TAG_OPEN)?;
    let tail = &line[start + PEER_TAG_OPEN.len()..];
    let end = tail.find(PEER_TAG_CLOSE)?;
    let id = tail[..end].trim();
    if id.is_empty() {
        return None;
    }
    let mut plain = String::with_capacity(line.len());
    plain.push_str(line[..start].trim_end());
    let rest = tail[end + PEER_TAG_CLOSE.len()..].trim_start();
    if !plain.is_empty() && !rest.is_empty() {
        plain.push(' ');
    }
    plain.push_str(rest);
    Some((id, plain))
}

/// 丢弃归属到未入住角色的内容块，并剥掉全部同伴标记。
///
/// 三种写法：
/// - 行尾标记（普通行）：只门控该行，用于逐条关系、逐行配置项；
/// - 行尾标记（`#` 标题）：门控整个小节，直到下一个标题；
/// - 独立成行的标记：门控紧随其后的段落，直到空行（用于 few-shot 对话块）。
pub(crate) fn filter_peer_blocks(text: &str, present: impl Fn(&str) -> bool) -> String {
    if !text.contains(PEER_TAG_OPEN) {
        return text.to_string();
    }
    let mut section_skip: Option<bool> = None;
    let mut paragraph_skip: Option<bool> = None;
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        if let Some((id, plain)) = split_peer_tag(line) {
            let keep = present(id);
            if section_skip == Some(true) && !plain.trim_start().starts_with('#') {
                continue;
            }
            if plain.trim().is_empty() {
                paragraph_skip = Some(!keep);
                continue;
            }
            if plain.trim_start().starts_with('#') {
                section_skip = Some(!keep);
                paragraph_skip = None;
                if keep {
                    out.push(plain);
                }
                continue;
            }
            if section_skip == Some(true) || paragraph_skip == Some(true) {
                continue;
            }
            if keep {
                out.push(plain);
            }
            continue;
        }
        if line.trim_start().starts_with('#') {
            section_skip = None;
            paragraph_skip = None;
            out.push(line.to_string());
            continue;
        }
        if line.trim().is_empty() {
            paragraph_skip = None;
            if section_skip != Some(true) {
                out.push(String::new());
            }
            continue;
        }
        if section_skip == Some(true) || paragraph_skip == Some(true) {
            continue;
        }
        out.push(line.to_string());
    }
    while out.last().is_some_and(|line| line.trim().is_empty()) {
        out.pop();
    }
    let mut compact: Vec<&str> = Vec::with_capacity(out.len());
    let mut blanks = 0usize;
    for line in &out {
        if line.trim().is_empty() {
            blanks += 1;
            if blanks > 1 {
                continue;
            }
        } else {
            blanks = 0;
        }
        compact.push(line);
    }
    compact.join("\n").trim().to_string()
}

/// 出厂/覆盖原文：编辑接口使用，保留同伴标记，避免用户保存时把门控弄丢。
pub fn resolve_section_raw(config: &PersonaConfig, section: CharacterSection, lang: &str) -> String {
    match section {
        CharacterSection::Examples | CharacterSection::CanonQuotes => {
            prepend_heading_localized(&config.identity.name,section,&strip_heading(&localized_section_for(&config.identity.name,section,lang)),lang)
        }
        _ => {
            let override_text = user_override_for(config, section);
            if override_text.trim().is_empty() {
                prepend_heading_localized(&config.identity.name,section,&strip_heading(&localized_section_for(&config.identity.name,section,lang)),lang)
            } else {
                let body = strip_heading(override_text);
                prepend_heading_localized(&config.identity.name, section, &body,lang)
            }
        }
    }
}

/// 获取某个段落的最终生效文本（用户覆盖或出厂默认），并丢弃未入住角色的内容块。
///
/// Examples 与 CanonQuotes 永远使用出厂默认：示例由每轮检索提供，语气基准不可覆盖。
/// 需要原文（含同伴标记）的编辑路径请用 [`resolve_section_raw`]。
pub fn resolve_section(config: &PersonaConfig, section: CharacterSection, lang: &str) -> String {
    filter_peer_blocks(&resolve_section_raw(config, section, lang), peer_present)
}

// ============================================================================
// 占位符泄露检测（保留不变）
// ============================================================================

/// 占位符匹配正则：`{identifier}` 形式
///
/// Rust `regex` crate 不支持 lookbehind/lookahead，所以先用此正则匹配所有
/// `{name}` 形式的子串，再在 `check_text_for_leaks` 中手动排除 `{{name}}`
/// （双花括号转义形式）。
static PLACEHOLDER_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\{[A-Za-z_][A-Za-z_0-9]*\}").unwrap());

/// 检查文本中是否有未渲染的 `{placeholder}` 占位符
///
/// 匹配 `{name}` / `{master_name}` / `{a1b2}` 形式的占位符，
/// 排除 `{{name}}` 双花括号转义形式（前后各多一个 `{`/`}`）。
///
/// 返回所有匹配到的占位符字符串（保留重复，便于计数）。
pub fn check_text_for_leaks(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let bytes = text.as_bytes();
    let mut leaks = Vec::new();
    for mat in PLACEHOLDER_RE.find_iter(text) {
        let start = mat.start();
        let end = mat.end();
        // 排除 `{{name}}` 转义形式：前一个字符是 `{` 且后一个字符是 `}`
        let prev_is_brace = start > 0 && bytes[start - 1] == b'{';
        let next_is_brace = end < bytes.len() && bytes[end] == b'}';
        if prev_is_brace && next_is_brace {
            continue;
        }
        // `${result}` / `${step.N.result}` 是工具链引用语法的字面量示例，
        // 由 tool_call_manager 在调用参数里解析，不是未渲染的模板占位符。
        if start > 0 && bytes[start - 1] == b'$' {
            continue;
        }
        leaks.push(mat.as_str().to_string());
    }
    leaks
}

/// 检查消息列表中 system 角色的消息是否有未渲染的占位符
///
/// 只扫描 `role == "system"` 的消息：user/assistant 消息可合法包含 `{...}`
/// （如 JSON、代码片段），扫描会产生误报。
///
/// **严重级别**：
/// - 测试模式（`cfg!(test)` 或环境变量 `VIVIAN_PROMPT_LEAK_RAISE=1`）：panic
/// - 生产模式：`tracing::warn!`
pub fn check_messages_for_leaks(messages: &[ChatMessage], context: &str) {
    let mut all_leaks: Vec<(usize, Vec<String>)> = Vec::new();
    for (idx, msg) in messages.iter().enumerate() {
        if msg.role != "system" {
            continue;
        }
        let hits = check_text_for_leaks(&msg.content);
        if !hits.is_empty() {
            all_leaks.push((idx, hits));
        }
    }

    if all_leaks.is_empty() {
        return;
    }

    let flat: Vec<String> = all_leaks.iter().flat_map(|(_, h)| h.iter().cloned()).collect();
    let unique: Vec<&str> = {
        let mut seen: Vec<&str> = flat.iter().map(|s| s.as_str()).collect();
        seen.sort();
        seen.dedup();
        seen
    };
    let indices: Vec<String> = all_leaks.iter().map(|(i, _)| i.to_string()).collect();
    let where_str = if context.is_empty() {
        format!("messages[{}].content", indices.join(","))
    } else {
        format!("{} | messages[{}].content", context, indices.join(","))
    };

    let msg = format!(
        "LLM payload contains {} unresolved placeholder occurrence(s) ({} unique): {:?} at {}",
        flat.len(),
        unique.len(),
        unique,
        where_str
    );

    let force_raise = cfg!(test)
        || std::env::var("VIVIAN_PROMPT_LEAK_RAISE")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes"))
            .unwrap_or(false);

    if force_raise {
        panic!("{}", msg);
    } else {
        tracing::warn!(target: "prompt_leak", "{}", msg);
    }
}

/// 检查单个文本字符串是否有未渲染的占位符（便捷封装）
///
/// 与 `check_messages_for_leaks` 相同的严重级别约定。
pub fn check_text_for_leaks_strict(text: &str, context: &str) {
    let leaks = check_text_for_leaks(text);
    if leaks.is_empty() {
        return;
    }

    let unique: Vec<&str> = {
        let mut seen: Vec<&str> = leaks.iter().map(|s| s.as_str()).collect();
        seen.sort();
        seen.dedup();
        seen
    };

    let where_str = if context.is_empty() {
        "text".to_string()
    } else {
        context.to_string()
    };

    let msg = format!(
        "Text contains {} unresolved placeholder occurrence(s) ({} unique): {:?} at {}",
        leaks.len(),
        unique.len(),
        unique,
        where_str
    );

    let force_raise = cfg!(test)
        || std::env::var("VIVIAN_PROMPT_LEAK_RAISE")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes"))
            .unwrap_or(false);

    if force_raise {
        panic!("{}", msg);
    } else {
        tracing::warn!(target: "prompt_leak", "{}", msg);
    }
}

/// 风格预设名称
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StylePreset {
    Default,
    Lively,
    Healing,
    Focused,
    Sweet,
}

impl StylePreset {
    pub fn as_str(&self) -> &'static str {
        match self {
            StylePreset::Default => "default",
            StylePreset::Lively => "lively",
            StylePreset::Healing => "healing",
            StylePreset::Focused => "focused",
            StylePreset::Sweet => "sweet",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "default" => Some(StylePreset::Default),
            "lively" => Some(StylePreset::Lively),
            "healing" => Some(StylePreset::Healing),
            "focused" => Some(StylePreset::Focused),
            "sweet" => Some(StylePreset::Sweet),
            _ => None,
        }
    }
}

impl Default for StylePreset {
    fn default() -> Self {
        StylePreset::Default
    }
}

pub fn load_style_preset_localized(name: &str, lang: &str) -> &'static str {
    match (name, crate::pipeline::prompt_templates::language(lang)) {
        ("default","zh") => include_str!("../../prompts/styles/01_default.zh.md"),
        ("default","ja") => include_str!("../../prompts/styles/01_default.ja.md"),
        ("default","en") => include_str!("../../prompts/styles/01_default.md"),
        ("lively","zh") => include_str!("../../prompts/styles/02_lively.zh.md"),
        ("lively","ja") => include_str!("../../prompts/styles/02_lively.ja.md"),
        ("lively","en") => include_str!("../../prompts/styles/02_lively.md"),
        ("healing","zh") => include_str!("../../prompts/styles/03_healing.zh.md"),
        ("healing","ja") => include_str!("../../prompts/styles/03_healing.ja.md"),
        ("healing","en") => include_str!("../../prompts/styles/03_healing.md"),
        ("focused","zh") => include_str!("../../prompts/styles/04_focused.zh.md"),
        ("focused","ja") => include_str!("../../prompts/styles/04_focused.ja.md"),
        ("focused","en") => include_str!("../../prompts/styles/04_focused.md"),
        ("sweet","zh") => include_str!("../../prompts/styles/05_sweet.zh.md"),
        ("sweet","ja") => include_str!("../../prompts/styles/05_sweet.ja.md"),
        ("sweet","en") => include_str!("../../prompts/styles/05_sweet.md"),
        _ => "",
    }
}
/// 编译时嵌入所有风格预设文件
fn style_preset_text(preset: StylePreset) -> &'static str {
    match preset {
        StylePreset::Default => include_str!("../../prompts/styles/01_default.md"),
        StylePreset::Lively => include_str!("../../prompts/styles/02_lively.md"),
        StylePreset::Healing => include_str!("../../prompts/styles/03_healing.md"),
        StylePreset::Focused => include_str!("../../prompts/styles/04_focused.md"),
        StylePreset::Sweet => include_str!("../../prompts/styles/05_sweet.md"),
    }
}

// ============================================================================
// 多语言 Framework 段落（zh / en）
// ============================================================================

/// 按名称加载风格预设文本（找不到返回空串）
pub fn load_style_preset(name: &str) -> &'static str {
    match StylePreset::from_str(name) {
        Some(p) => style_preset_text(p),
        None => "",
    }
}

// ============================================================================
// 硬约束指令标志（PERSONA_LOAD）
// ============================================================================

/// 渲染角色硬约束指令标志块（config/flag 风格）
///
/// 以 `[PERSONA_LOAD ...]` 标记包裹的全大写标记列表，编码角色的硬性约束。
/// 语言标志按界面语言动态生成，不固定为中文；其余标志来自角色包的 `flags.json`。
/// 注入位置在 Character 块最顶部，利用首位效应让 LLM 将其当作硬配置遵守。
pub fn render_persona_flags_block(config: &PersonaConfig, lang: &str) -> String {
    let package_flags: Vec<String> = crate::character_packages::active().into_iter().find(|p|p.name==config.identity.name).and_then(|p|serde_json::from_str(&crate::character_packages::text(&p.id,"flags.json")).ok()).unwrap_or_default();
    let flags = package_flags;
    let lang_flag = match crate::pipeline::prompt_modules::normalize_lang(lang) {
        "en" => "LANG_EN_US_ONLY",
        "ja" => "LANG_JA_JP_ONLY",
        _ => "LANG_ZH_CN_ONLY",
    };
    let mut core = vec![lang_flag];
    let mut seeds = vec![];
    for flag in &flags {
        if flag.starts_with("IDENTITY_") || flag.starts_with("SELF_CLAIM_")
            || flag.starts_with("ROLE_") || flag.starts_with("REFUSE_") || flag == "DIRECT_NOT_DISRESPECTFUL" {
            core.push(flag.as_str());
        } else { seeds.push(flag.as_str()); }
    }
    format!("[PERSONA_LOAD]\n[CORE_IDENTITY_AND_BOUNDARIES]\n{}\n[INITIAL_TEMPERAMENT_AND_STYLE - TENDENCIES, NOT QUOTAS]\n{}\n[/PERSONA_LOAD]",
        core.join("\n"), format!("{}\nWarm greetings, appreciation, playful participation and honest help are compatible with equal companionship. REFUSE_SERVICE_SPEECH excludes canned service closers, not ordinary kindness. Temperament guides a response; it never requires a tease, correction or emotional distance.", seeds.join("\n")))
}

// ============================================================================
// 公开渲染接口
// ============================================================================

/// 从文本中截取 `start_marker` 到 `end_marker` 之间的子串（用于从 Markdown 文档里
/// 提取供 LLM 注入的纯配置/规则块）。`end_marker` 为空时截取到文本末尾。
/// 两个边界均按字节定位，`find` 返回安全字符边界。
fn extract_between<'a>(text: &'a str, start_marker: &str, end_marker: &str) -> &'a str {
    let start = text.find(start_marker).unwrap_or(0);
    let body = &text[start..];
    if end_marker.is_empty() {
        return body;
    }
    let end = body.find(end_marker).unwrap_or(body.len());
    &body[..end]
}

pub fn render_persona_config_block_localized(config: &PersonaConfig, lang: &str) -> String {
    let md = filter_peer_blocks(&localized_section_for(&config.identity.name, CharacterSection::PersonaConfig,lang), peer_present);
    // 终止到「## 中层」前的分隔线，避免把 markdown `---` 一并注入
    let end = match crate::pipeline::prompt_templates::language(lang) {
        "en" => "\n---\n\n## Middle Layer", "ja" => "\n---\n\n## 中層", _ => "\n---\n\n## 中层",
    };
    let cfg_block = extract_between(&md, "【PERSONA_CONFIG】", end).trim();
    let rules_block = extract_between(&md, "【PERSONA_RULES】", "").trim();
    // 权重行（`TSUNDERE=0.30`）是人设卡的数字镜像，不是可执行指令：模型无法据此
    // 稳定调节表现，而真正消费这些数值的是 `PersonaConfig.expression` →
    // 心理学层（`PersonaProfile::from_expression`）与关系混合。留在 prompt 里只会
    // 把"扮演一个人"推向"执行一份配置"，故只保留可读的语义行。
    let cfg_block = strip_numeric_weights(cfg_block);

    let mut parts: Vec<String> = Vec::new();
    if !cfg_block.is_empty() {
        parts.push(cfg_block);
    }
    // ritual / habit_awareness 目前没有心理学维度承接（见 `sync_from_persona_hint`），
    // 因此单独渲染成可执行措辞，让这两个权重真正影响行为而不是只躺在 traits.json 里。
    let dials = render_expression_dials(&config.expression, lang);
    if !dials.is_empty() {
        parts.push(dials);
    }
    if !rules_block.is_empty() {
        parts.push(rules_block.to_string());
    }
    parts.join("\n\n")
}

/// 删除 `KEY=0.30` 形式的纯数值权重行，并顺带收掉因之变空的小节标题。
///
/// 判定只认「全大写键 + 可解析为 f64 的值」，因此 `WHEN_USER_SAD=LISTEN_...`
/// 这类语义行与 `CANON_FAVORITE=PLAIN_WHITE_RICE` 都不受影响。
fn strip_numeric_weights(block: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut pending_header: Option<String> = None;
    let mut kept_content = 0usize;
    for line in block.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let is_header = !trimmed.contains('=')
            && trimmed
                .chars()
                .all(|c| c.is_ascii_uppercase() || c == '_' || c == '-' || c == ' ');
        if is_header {
            if let Some(header) = pending_header.take() {
                if kept_content > 0 {
                    out.push(header);
                }
            }
            pending_header = Some(line.to_string());
            kept_content = 0;
            continue;
        }
        let is_numeric_weight = trimmed.split_once('=').is_some_and(|(key, value)| {
            !key.is_empty()
                && key.chars().all(|c| c.is_ascii_uppercase() || c == '_' || c.is_ascii_digit())
                && value.trim().parse::<f64>().is_ok()
        });
        if is_numeric_weight {
            continue;
        }
        if let Some(header) = pending_header.take() {
            out.push(header);
        }
        out.push(line.to_string());
        kept_content += 1;
    }
    if let Some(header) = pending_header {
        if kept_content > 0 {
            out.push(header);
        }
    }
    out.join("\n").trim().to_string()
}

/// 把没有下游承接的表达维度渲染成可执行的一句话。
///
/// 只处理 `ritual` / `habit_awareness`：其余六维已由 `PersonaProfile` 消费，
/// 重复写进 prompt 只会增加"配置腔"。
fn render_expression_dials(expr: &super::schemas::CharacterExpression, lang: &str) -> String {
    let language = crate::pipeline::prompt_templates::language(lang);
    let ritual = match language {
        "en" => match expr.ritual {
            r if r >= 0.65 => "RITUAL_DIAL  keeps a few fixed-time greetings and remembers dates that matter to you, without turning them into a ceremony",
            r if r >= 0.35 => "RITUAL_DIAL  remembers dates when they come up; no scheduled greetings",
            _ => "RITUAL_DIAL  no scheduled greetings or anniversaries; follows the day as it happens",
        },
        "ja" => match expr.ritual {
            r if r >= 0.65 => "RITUAL_DIAL  決まった時間の挨拶や大事な日を覚えていて、儀式にはしない",
            r if r >= 0.35 => "RITUAL_DIAL  話に出た記念日は覚えているが、自分から挨拶はしない",
            _ => "RITUAL_DIAL  決まった挨拶や記念日は設けない。その日なりに過ごす",
        },
        _ => match expr.ritual {
            r if r >= 0.65 => "RITUAL_DIAL  会记住固定时段的问候和你在意的日子，但不搞成仪式",
            r if r >= 0.35 => "RITUAL_DIAL  日子被提起时记得住，不主动安排节日问候",
            _ => "RITUAL_DIAL  不安排固定问候或纪念日，日子怎么过就怎么接",
        },
    };
    let habit = match language {
        "en" => match expr.habit_awareness {
            r if r >= 0.65 => "HABIT_DIAL  notices your routine and mentions a change at the right moment, without health lectures",
            r if r >= 0.35 => "HABIT_DIAL  notices obvious routine changes and may say one line about it",
            _ => "HABIT_DIAL  does not track your routine; reacts to what is said in the moment",
        },
        "ja" => match expr.habit_awareness {
            r if r >= 0.65 => "HABIT_DIAL  生活リズムに気づき、変わった時にちょうどよく一言添える。健康説教はしない",
            r if r >= 0.35 => "HABIT_DIAL  明らかなリズムの変化には気づいて一言言うことがある",
            _ => "HABIT_DIAL  生活リズムは追わない。その場で言われたことに反応する",
        },
        _ => match expr.habit_awareness {
            r if r >= 0.65 => "HABIT_DIAL  会留意你的作息，在合适时机关心一句，不做健康说教",
            r if r >= 0.35 => "HABIT_DIAL  注意到明显的作息变化时会提一句",
            _ => "HABIT_DIAL  不追踪你的作息，只对当下说的内容反应",
        },
    };
    format!("[BEHAVIORAL_DIALS]\n{ritual}\n{habit}\n[/BEHAVIORAL_DIALS]")
}

/// 渲染语言风格块（`LanguageStyle` → `[LANGUAGE_STYLE]`）
///
/// `LanguageStyle` 是人格卡片可覆盖的结构化口癖配置（`persona_card.rs` 的
/// `language_style_override` → `mod.rs` 的卡片覆盖逻辑）。这里把它压成紧凑规则块，
/// 让卡片里设的口头禅 / 语气词 / 长度偏好真正进入 prompt，而不只靠自然语言
/// `speech.md`。
///
/// 结构标识保持英文；表达说明按界面语言从三语模板读取。
///
/// 只输出有信息量的行：空列表与关闭项不占 token。整个块最多 8 行。
pub fn render_language_style_block(config: &PersonaConfig) -> String { render_language_style_block_localized(config, "en") }
pub fn render_language_style_block_localized(config: &PersonaConfig, lang: &str) -> String {
    use crate::pipeline::prompt_templates::{text, render};
    let ls = &config.language_style;
    let catchphrases = ls.catchphrases.join(" / ");
    let particles = ls.preferred_sentence_final_particles.join(" ");
    let mut lines = Vec::new();
    if !ls.catchphrases.is_empty() { lines.push(format!("CATCHPHRASES     {}", render(lang,"catchphrases",&[("value",&catchphrases)]))); }
    if ls.use_sentence_final_particles && !ls.preferred_sentence_final_particles.is_empty() { lines.push(format!("SENTENCE_FINAL   {}",render(lang,"particles",&[("value",&particles)]))); }
    let length = match ls.response_length_bias.trim().to_ascii_lowercase().as_str() { "long"=>Some("length_long"),"medium"=>Some("length_medium"),"short"=>Some("length_short"),_=>None };
    if let Some(key)=length { lines.push(format!("LENGTH_BIAS      {}",text(lang,key))); }
    if ls.prefer_rhetorical_questions { lines.push(format!("RHETORICAL_OK    {}",text(lang,"rhetorical"))); }
    if !ls.allow_teasing { lines.push(format!("NO_TEASING       {}",text(lang,"no_teasing"))); }
    // `teasing_cooldown` 只当开关用（0 = 调侃关闭）：规则是定性表述。
    // 把数字写进 prompt（「每 N 轮至多调侃一次」）是条**模型数不出来的硬约束**——
    // 它拿不到轮次计数，也没有状态喂进来，只能猜；而称呼冷却有这样的状态
    // （`address_cooldown` 每轮注入），两者别混为一谈。
    else if ls.teasing_cooldown > 0 { lines.push(format!("TEASE_SPARINGLY  {}",text(lang,"teasing"))); }
    if ls.quiet_delivery { lines.push(format!("QUIET_DELIVERY   {}",text(lang,"quiet_delivery"))); }
    lines.push(if ls.max_consecutive_questions <= 1 { format!("ONE_QUESTION     {}",text(lang,"one_question")) }
        else { format!("QUESTION_LIMIT   {}",render(lang,"question_limit",&[("value",&ls.max_consecutive_questions.to_string())])) });
    if ls.use_action_descriptions { lines.push(format!("ACTION_DESC_OK   {}",text(lang,"actions"))); }
    format!("[LANGUAGE_STYLE]\n{}\n[/LANGUAGE_STYLE]",lines.join("\n"))
}

/// 渲染 Character 块：协议 + 结构化配置 + 语言风格 + 身份 + 人格 + 背景 + 兴趣 + 外观 + 说话风格 + 经典台词 + 关系
///
/// 所有段落均支持用户自定义覆盖（CanonQuotes / PersonaConfig 除外，它们作为出厂常驻骨架），
/// 留空则使用 characters/{id}/ 下的出厂 md 文件。
/// 陪伴对话单独用 `CompanionPrompt` 包装示例和语气参考。
/// 注入顺序（首位效应）：
/// 1. `[PERSONA_LOAD]` 硬约束标志（快速红线的压缩骨架）
/// 2. `[PERSONA_PROTOCOL]` 配置协议（解析规则 + 优先级链，do-not-embody）
/// 3. `【PERSONA_CONFIG】` 结构化人格配置（底层 + 顶层行为规则）
/// 4. `[LANGUAGE_STYLE]` 结构化口癖/长度偏好（人格卡片可覆盖，规则类英文）
/// 5. 自然语言段落（identity / personality / background / ...）

/// Character 块注入档位（按关系熟悉度裁剪低频参考段落）
///
/// 认识之后（Acquainted 及以上）不每轮注入 Background / Interests / Appearance——
/// 这些是"初次见面自我介绍"性质的内容，老朋友早已知道，且桌宠形象已可视化外观。
/// 阈值取 Acquainted：这两段合计约 1.5K tokens，而熟悉度在
/// Stranger→Acquainted 之间的停留时间最长；晚一档切换等于长期多养一段静态前缀，
/// 又挤占动态区预算。关系阶段变化低频（数天/数周量级），切换代价可接受。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CharacterBlockTier {
    /// 完整档：全部段落（Stranger）
    Full,
    /// 精简档：裁掉 Background / Interests / Appearance（Acquainted 及以上）
    Compact,
}

impl CharacterBlockTier {
    /// 由关系阶段序号推导档位
    ///
    /// stage: 0=陌生 1=认识 2=熟悉 3=亲密 4=挚友
    pub fn from_relationship_stage(stage: u8) -> Self {
        if stage >= 1 {
            Self::Compact
        } else {
            Self::Full
        }
    }
}

pub fn render_character_block(config: &PersonaConfig, lang: &str) -> String {
    render_character_block_tiered(config, lang, CharacterBlockTier::Full)
}

/// 按档位渲染 Character 块（Compact 档裁掉 Background / Interests / Appearance）
pub fn render_character_block_tiered(
    config: &PersonaConfig,
    lang: &str,
    tier: CharacterBlockTier,
) -> String {
    render_character_block_growing(config, lang, tier, &[])
}

/// 出厂禁忌 → 本地化模板。按 **description** 而不是下标映射：下标绑在一张会被
/// 增删的列表上，删掉一条就会让后面的条目错位成别人的模板。
///
/// 出厂默认的「不写动作旁白」**不注入**：它已由 `safety.TEXT_SPEECH_ONLY`
/// 与 `output_format` 的 `text` 字段说明每轮覆盖，同一句在三个层里逐字重复
/// 只会稀释显著性。角色自己的覆盖（内容与出厂不同）照常注入。
fn localized_taboo(config: &PersonaConfig, taboo: &super::schemas::TabooRule, lang: &str) -> Option<String> {
    let factory = &super::schemas::default_persona_for(&config.identity.name.to_lowercase());
    let key = match taboo.description.as_str() {
        "Name lock" => "taboo_name",
        "No customer-service speech" => "taboo_service",
        "No action descriptions in text" => "taboo_actions",
        _ => return Some(taboo.prompt_instruction.clone()),
    };
    let is_factory_default = factory
        .identity
        .taboos
        .iter()
        .find(|t| t.description == taboo.description)
        .is_some_and(|t| t.prompt_instruction == taboo.prompt_instruction);
    if key == "taboo_actions" && is_factory_default {
        return None;
    }
    Some(crate::pipeline::prompt_templates::render(lang, key, &[("name", &config.identity.name)]))
}

/// Conversation card: readable character material, without configuration protocols
/// or a second library of scripted reactions. Explicit overrides and learned scopes apply.
const ALL_DIALOGUE_SECTIONS: [CharacterSection; 7] = [
    CharacterSection::Identity, CharacterSection::Personality, CharacterSection::Speech,
    CharacterSection::Background, CharacterSection::Interests, CharacterSection::Relationships,
    CharacterSection::Appearance,
];

/// 稳定前缀专用的五段：不含随话题变化的背景/兴趣/外观。
///
/// 这五段放在 `[PERSONA_FOCUS]` 之前，字节内容跨轮不变，provider 的 prompt
/// cache 才能命中；话题相关的三段改由近因位注入。
pub const STABLE_DIALOGUE_SECTIONS: [CharacterSection; 5] = [
    CharacterSection::Identity, CharacterSection::Personality, CharacterSection::Speech,
    CharacterSection::Relationships, CharacterSection::CanonQuotes,
];

pub const FOCUS_DIALOGUE_SECTIONS: [CharacterSection; 3] = [
    CharacterSection::Background, CharacterSection::Interests, CharacterSection::Appearance,
];

pub fn render_dialogue_card(
    config: &PersonaConfig, lang: &str, entries: &[super::evolution::EvolutionEntry],
) -> String {
    render_dialogue_card_sections(config, lang, entries, &ALL_DIALOGUE_SECTIONS, None, 0, true)
}

/// 稳定前缀：身份/人格/说话风格/经典台词/关系 + 语言风格 + 禁忌。
pub fn render_dialogue_card_stable(
    config: &PersonaConfig, lang: &str, entries: &[super::evolution::EvolutionEntry],
) -> String {
    render_dialogue_card_sections(config, lang, entries, &STABLE_DIALOGUE_SECTIONS, None, 0, true)
}

/// 近因位：背景/兴趣/外观按本轮话题取 2-3 条。
///
/// 放在当前用户轮之后，内容每轮都会变；正因为变了，才不能放进稳定前缀。
/// Canonical quotes 是固定语气基准，不参与话题筛选。
pub fn render_persona_focus_section(
    config: &PersonaConfig, lang: &str, topic: &str, stage: u8,
) -> String {
    let mut sections = Vec::new();
    for section in FOCUS_DIALOGUE_SECTIONS {
        let text = resolve_section(config, section, lang);
        let focused = super::contextual_section::select_focused_lines(&text, topic, stage);
        if !focused.trim().is_empty() {
            sections.push(focused);
        }
    }
    if sections.is_empty() {
        return String::new();
    }
    // 包尾护栏必须跟着回复语言走。它坐在近因位（当前用户轮之后），
    // 中文句子混进 en/ja 轮次时模型会直接把它当语气样本。
    let (open, close) = match crate::pipeline::prompt_modules::normalize_lang(lang) {
        "en" => (
            "[PERSONA_FOCUS — long-term reference details, not current events]",
            "These are her long-standing preferences and appearance. Bring them out when the topic touches them; do not recite them line by line, and do not treat them as something that just happened.",
        ),
        "ja" => (
            "[PERSONA_FOCUS — 長期的な参考の細部であり、今の出来事ではない]",
            "これは彼女の長く続く好みと外見の設定。話題が自然に触れたときにだけ出し、一つずつ読み上げず、たった今起きたことのように扱わない。",
        ),
        _ => (
            "[PERSONA_FOCUS — 长期参考细节，不是当前事件]",
            "这些是她长期喜好与外貌设定；话题自然涉及时带出即可，不要逐条复述，也不要当成刚刚发生的事。",
        ),
    };
    format!(
        "{open}\n{}\n[/PERSONA_FOCUS]\n{close}",
        sections.join("\n\n---\n\n")
    )
}

fn render_dialogue_card_sections(
    config: &PersonaConfig, lang: &str, entries: &[super::evolution::EvolutionEntry],
    selected: &[CharacterSection], topic: Option<&str>, stage: u8, include_tail: bool,
) -> String {
    let scopes: Vec<&str> = entries.iter().filter(|e| e.active()).map(|e| e.scope.as_str()).collect();
    let mut sections = Vec::new();
    for &section in selected {
        let mut text = resolve_section(config, section, lang);
        if section == CharacterSection::Personality && config.personality_definition.trim().is_empty() {
            text = filter_seed_scenes(&text, &scopes);
        }
        if let Some(topic) = topic {
            if FOCUS_DIALOGUE_SECTIONS.contains(&section) {
                text = super::contextual_section::select_focused_lines(&text, topic, stage);
            }
        }
        sections.push(text);
    }
    if include_tail {
        sections.push(render_language_style_block_localized(config, lang));
        let flag_hints = render_package_flag_hints(config, lang);
        if !flag_hints.is_empty() {
            sections.push(flag_hints);
        }
        let behavior_cues = render_persona_behavior_cues(config, lang);
        if !behavior_cues.is_empty() {
            sections.push(behavior_cues);
        }
        sections.extend(
            config
                .identity
                .taboos
                .iter()
                .filter(|t| t.enabled)
                .filter_map(|taboo| localized_taboo(config, taboo, lang)),
        );
    }
    sections.into_iter().filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join("\n\n")
}

/// Keep the selected speaker clear without repeating the stable character card.
pub fn render_dialogue_note(config: &PersonaConfig, lang: &str) -> String {
    crate::pipeline::prompt_templates::render(lang, "character_note", &[("name", &config.identity.name)])
}

/// Keep explicit scene edits without repeating factory response scripts.
pub fn render_dialogue_preferences(config: &PersonaConfig, mode: SceneMode) -> String {
    let mut lines = Vec::new();
    if let Some(scene) = config.scene_modes.get(&mode) {
        let factory = super::schemas::DEFAULT_SCENE_MODES.get(&mode);
        if factory.map(|default| &default.description) != Some(&scene.description) {
            lines.push(scene.description.clone());
        }
        if factory.map(|default| &default.extra_instructions) != Some(&scene.extra_instructions) {
            lines.extend(scene.extra_instructions.clone());
        }
    }
    if lines.is_empty() { String::new() } else {
        format!("[EXPLICIT SCENE PREFERENCES]\n{}\n[/EXPLICIT SCENE PREFERENCES]", lines.join("\n"))
    }
}

/// Dialogue behaviour is specified by rules. Expression references are selected
/// from the sourced corpus, without unconditional authored seed dialogue.
pub fn render_dialogue_seed_examples(config: &PersonaConfig, learned: &[String]) -> Option<String> {
    render_dialogue_seed_examples_for_contact(config, learned, false)
}

/// Foreign-language turns must not fall back to the Chinese seed dialogue.
pub fn render_dialogue_seed_examples_localized(config: &PersonaConfig, learned: &[String], first_contact: bool, lang: &str) -> Option<String> {
    let lang = crate::pipeline::prompt_modules::normalize_lang(lang);
    if lang == "zh" { return render_dialogue_seed_examples_for_contact(config, learned, first_contact); }
    None
}

pub fn render_dialogue_seed_examples_for_contact(_config: &PersonaConfig, _learned: &[String], _first_contact: bool) -> Option<String> {
    // First-contact behaviour is specified by rules, not invented dialogue.
    None
}

/// Map non-redundant package `flags.json` constraints into a short natural-language line.
/// Avoids injecting the legacy all-caps `[PERSONA_LOAD]` protocol block into companion chat.
pub fn render_package_flag_hints(config: &PersonaConfig, lang: &str) -> String {
    let flags: Vec<String> = crate::character_packages::active()
        .into_iter()
        .find(|p| p.name == config.identity.name)
        .and_then(|p| serde_json::from_str(&crate::character_packages::text(&p.id, "flags.json")).ok())
        .unwrap_or_default();
    let lang = crate::pipeline::prompt_modules::normalize_lang(lang);
    let mut hints: Vec<&'static str> = Vec::new();
    for flag in &flags {
        let hint = match (lang, flag.as_str()) {
            ("en", "NO_FORCED_CATCHPHRASES") => "do not force catchphrases",
            ("ja", "NO_FORCED_CATCHPHRASES") => "口癖を無理に入れない",
            (_, "NO_FORCED_CATCHPHRASES") => "不强行塞口癖",
            ("en", "NO_FORCED_SLANG_OR_CATCHPHRASES") => "do not force slang or catchphrases",
            ("ja", "NO_FORCED_SLANG_OR_CATCHPHRASES") => "スラングや口癖を無理に入れない",
            (_, "NO_FORCED_SLANG_OR_CATCHPHRASES") => "不硬塞流行语或口癖",
            ("en", "REFUSE_UNSOLICITED_LECTURE") => "do not give unsolicited lectures",
            ("ja", "REFUSE_UNSOLICITED_LECTURE") => "頼まれていない説教をしない",
            (_, "REFUSE_UNSOLICITED_LECTURE") => "不主动说教",
            ("en", "TSUNDERE_WARMTH_OVER_HOSTILITY") => "keep warmth underneath teasing rather than hostility",
            ("ja", "TSUNDERE_WARMTH_OVER_HOSTILITY") => "軽口の裏に温かさを保ち、敵意にしない",
            (_, "TSUNDERE_WARMTH_OVER_HOSTILITY") => "嘴硬里留着暖意，不带敌意",
            ("en", "DIRECT_NOT_DISRESPECTFUL") => "stay direct without being disrespectful",
            ("ja", "DIRECT_NOT_DISRESPECTFUL") => "率直に話すが無礼にはしない",
            (_, "DIRECT_NOT_DISRESPECTFUL") => "直说但不失分寸",
            ("en", "CARE_GROUNDED_IN_CURRENT_DIALOGUE") => "ground any care in what was actually said",
            ("ja", "CARE_GROUNDED_IN_CURRENT_DIALOGUE") => "気遣いは実際の会話に根ざしたものだけにする",
            (_, "CARE_GROUNDED_IN_CURRENT_DIALOGUE") => "关心只落在当前聊到的具体事上",
            ("en", "WARMTH_THROUGH_ATTENTION_AND_RESPONSE") => "show warmth through real attention, not canned comfort",
            ("ja", "WARMTH_THROUGH_ATTENTION_AND_RESPONSE") => "定型の慰めではなく注意と返答で温かさを示す",
            (_, "WARMTH_THROUGH_ATTENTION_AND_RESPONSE") => "用认真接话表达在意，不套安慰模板",
            ("en", "SPEECH_CLEAR_UNHURRIED") => "speak clearly and unhurriedly",
            ("ja", "SPEECH_CLEAR_UNHURRIED") => "落ち着いて分かりやすく話す",
            (_, "SPEECH_CLEAR_UNHURRIED") => "说话清楚、不急躁",
            ("en", "SPEECH_CASUAL_TYPING") => "keep casual chat phrasing natural and unforced",
            ("ja", "SPEECH_CASUAL_TYPING") => "雑談の言い回しは自然で力を抜いたものにする",
            (_, "SPEECH_CASUAL_TYPING") => "闲聊语感自然松弛",
            ("en", "PERSONALITY_STEADY_TEMPER_NO_GRUDGE") => "keep an even temper and do not hold grudges",
            ("ja", "PERSONALITY_STEADY_TEMPER_NO_GRUDGE") => "気性は落ち着かせて根に持たない",
            (_, "PERSONALITY_STEADY_TEMPER_NO_GRUDGE") => "情绪稳，不记仇",
            _ => continue,
        };
        if !hints.contains(&hint) {
            hints.push(hint);
        }
    }
    if hints.is_empty() {
        return String::new();
    }
    let sep = if lang == "en" { "; " } else { "；" };
    let label = match lang {
        "en" => "Character habits: ",
        "ja" => "キャラの癖：",
        _ => "角色习惯：",
    };
    format!("{label}{}", hints.join(sep))
}

/// Extract readable `BEHAVIOR` and `MOOD_LINK` tendencies from `persona_config*.md`
/// without injecting `【PERSONA_CONFIG】`, `【PERSONA_RULES】`, or numeric weights.
pub fn render_persona_behavior_cues(config: &PersonaConfig, lang: &str) -> String {
    let md = filter_peer_blocks(
        &localized_section_for(&config.identity.name, CharacterSection::PersonaConfig, lang),
        peer_present,
    );
    let end = match crate::pipeline::prompt_templates::language(lang) {
        "en" => "\n---\n\n## Middle Layer",
        "ja" => "\n---\n\n## 中層",
        _ => "\n---\n\n## 中层",
    };
    let cfg_block = extract_between(&md, "【PERSONA_CONFIG】", end);
    let mut section = "";
    let mut lines: Vec<String> = Vec::new();
    for raw in cfg_block.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('【') {
            continue;
        }
        if !trimmed.contains('=') {
            section = trimmed;
            continue;
        }
        if !matches!(section, "BEHAVIOR" | "MOOD_LINK") {
            continue;
        }
        let Some((key, val)) = trimmed.split_once('=') else { continue; };
        let key = key.trim().to_ascii_lowercase().replace('_', " ");
        let val = val.trim().to_ascii_lowercase().replace('_', " ");
        if !key.is_empty() && !val.is_empty() {
            lines.push(format!("- {key}: {val}"));
        }
        if lines.len() >= 10 {
            break;
        }
    }
    if lines.is_empty() {
        return String::new();
    }
    let header = match crate::pipeline::prompt_modules::normalize_lang(lang) {
        "en" => "Situational tendencies:",
        "ja" => "場面ごとの傾向：",
        _ => "情境反应倾向：",
    };
    format!("{header}\n{}", lines.join("\n"))
}

/// Match `user_input` against a character package's `scenes*.md` and return only the
/// single best-matching scene cue (0 chars when nothing matches, preserving cache/tokens).
pub fn render_matched_scene_cue(char_id: &str, lang: &str, user_input: &str) -> String {
    let lang = crate::pipeline::prompt_modules::normalize_lang(lang);
    let input = user_input.trim().to_lowercase();
    if char_id.trim().is_empty() || input.is_empty() {
        return String::new();
    }
    let raw = if lang == "zh" {
        crate::character_packages::text(char_id, "scenes.md")
    } else {
        crate::character_packages::text(char_id, &format!("scenes.{lang}.md"))
    };
    if raw.trim().is_empty() {
        return String::new();
    }
    parse_and_match_scene_cue(&raw, lang, &input)
}

fn parse_and_match_scene_cue(raw: &str, lang: &str, input_lower: &str) -> String {
    struct SceneEntry {
        tag: String,
        samples: Vec<String>,
        hints: Vec<String>,
    }
    let mut scenes: Vec<SceneEntry> = Vec::new();
    let mut current: Option<SceneEntry> = None;
    let mut sub = "";
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("## ") {
            if let Some(done) = current.take() {
                scenes.push(done);
            }
            let tag = rest.trim().trim_matches(|c| c == '[' || c == ']').to_string();
            current = (!tag.is_empty()).then_some(SceneEntry {
                tag,
                samples: Vec::new(),
                hints: Vec::new(),
            });
            sub = "";
            continue;
        }
        let Some(entry) = current.as_mut() else { continue; };
        if let Some(rest) = trimmed.strip_prefix("### ") {
            let h = rest.to_lowercase();
            sub = if h.contains("样本") || h.contains("sample") || h.contains("cue") || h.contains("マッチ") {
                "samples"
            } else if h.contains("参考") || h.contains("台词") || h.contains("line") || h.contains("台詞") {
                "hints"
            } else {
                ""
            };
            continue;
        }
        if trimmed.is_empty() {
            continue;
        }
        if let Some(keys) = trimmed.strip_prefix("关键词：").or_else(|| trimmed.strip_prefix("Keywords:")) {
            for tok in keys.split(['、', ',', '，', ' ']) {
                let tok = tok.trim().to_lowercase();
                if !tok.is_empty() {
                    entry.samples.push(tok);
                }
            }
            continue;
        }
        if let Some(hint) = trimmed.strip_prefix("回应：").or_else(|| trimmed.strip_prefix("Reply:")) {
            let hint = hint.trim();
            if !hint.is_empty() {
                entry.hints.push(hint.to_string());
            }
            continue;
        }
        match sub {
            "samples" => {
                for tok in trimmed.split([' ', '、', ',', '，']) {
                    let tok = tok.trim().to_lowercase();
                    if !tok.is_empty() {
                        entry.samples.push(tok);
                    }
                }
            }
            "hints" => {
                let hint = trimmed.strip_prefix("- ").unwrap_or(trimmed).trim();
                if !hint.is_empty() {
                    entry.hints.push(hint.to_string());
                }
            }
            _ => {}
        }
    }
    if let Some(done) = current {
        scenes.push(done);
    }

    let mut best: Option<(usize, &SceneEntry)> = None;
    for scene in &scenes {
        if scene.hints.is_empty() {
            continue;
        }
        let mut best_len = 0usize;
        for sample in &scene.samples {
            let len = sample.chars().count();
            let matched = if len < 2 {
                input_lower == sample.as_str()
            } else {
                input_lower.contains(sample.as_str())
            };
            if matched && len > best_len {
                best_len = len;
            }
        }
        if best_len > 0 && best.is_none_or(|(prev, _)| best_len > prev) {
            best = Some((best_len, scene));
        }
    }
    let Some((_, scene)) = best else {
        return String::new();
    };
    let guide = crate::pipeline::prompt_templates::text(lang, "scene_cues");
    let hints: Vec<String> = scene.hints.iter().take(2).map(|h| format!("- {h}")).collect();
    format!("[SCENE CUE: {}]\n{guide}\n{}", scene.tag, hints.join("\n"))
}

/// Remove only factory scene examples whose scope has acquired a supported interpretation.
/// Explicit user overrides are preserved; unrelated seed scenes and stable temperament stay.
pub fn render_character_block_growing(
    config: &PersonaConfig, lang: &str, tier: CharacterBlockTier,
    entries: &[super::evolution::EvolutionEntry],
) -> String {
    let scopes: Vec<&str> = entries.iter().filter(|e| e.active()).map(|e| e.scope.as_str()).collect();
    let protocol = crate::pipeline::prompt_templates::text(lang, "persona_protocol").to_owned();
    let persona_config = filter_seed_config(&render_persona_config_block_localized(config,lang), &scopes);
    let mut sections = match tier {
        CharacterBlockTier::Full => vec![
            resolve_section(config, CharacterSection::Identity, lang),
            resolve_section(config, CharacterSection::Personality, lang),
            resolve_section(config, CharacterSection::Background, lang),
            resolve_section(config, CharacterSection::Interests, lang),
            resolve_section(config, CharacterSection::Appearance, lang),
            resolve_section(config, CharacterSection::Speech, lang),
            resolve_section(config, CharacterSection::CanonQuotes, lang),
            resolve_section(config, CharacterSection::Relationships, lang),
        ],
        CharacterBlockTier::Compact => vec![
            resolve_section(config, CharacterSection::Identity, lang),
            resolve_section(config, CharacterSection::Personality, lang),
            resolve_section(config, CharacterSection::Speech, lang),
            resolve_section(config, CharacterSection::CanonQuotes, lang),
            resolve_section(config, CharacterSection::Relationships, lang),
        ],
    };

    // Both tiers place personality immediately after identity.
    if config.personality_definition.trim().is_empty() {
        sections[1] = filter_seed_scenes(&sections[1], &scopes);
    }
    // 顶层不放 [PERSONA_LOAD] 这类全大写旗标清单：它的约束已由 speech /
    // banned_phrases / output 规则表达，以配置块开场会把模型训练成规格执行器。
    let mut head: Vec<String> = vec![
        crate::pipeline::prompt_templates::text(lang, "character_perspective").to_owned()];
    if !protocol.trim().is_empty() {
        head.push(protocol);
    }
    if !persona_config.trim().is_empty() {
        head.push(persona_config);
    }
    // 结构化语言风格：紧跟在 persona_config 之后，同属"可被卡片覆盖的结构化配置"，
    // 与后面的自然语言 speech.md 互补（前者是可调旋钮，后者是语感长文）。
    let language_style = render_language_style_block_localized(config, lang);
    if !language_style.is_empty() {
        head.push(language_style);
    }

    format!("{}\n\n{}", head.join("\n\n"), sections.join("\n\n---\n\n"))
}

/// Scene tags live on headings, so a future translation can reorder sections safely.
fn filter_seed_scenes(text: &str, scopes: &[&str]) -> String {
    let mut skip = false;
    let mut lines = vec![];
    for line in text.lines() {
        if line.starts_with("## ") {
            skip = scopes.iter().any(|scope| line.contains(&format!("<!-- growth:{scope} -->")));
        }
        if !skip {
            lines.push(line.split(" <!-- growth:").next().unwrap_or(line));
        }
    }
    lines.join("\n")
}

fn filter_seed_config(text: &str, scopes: &[&str]) -> String {
    text.lines().filter(|line| {
        let l = line.trim();
        !scopes.iter().any(|scope| match *scope {
            "comfort" => l.starts_with("WHEN_USER_PRETENDING_OK=") || l.starts_with("WHEN_USER_SAD=") || l.starts_with("WHEN_FRIGHTENED_CANNOT_COMFORT=") || l.starts_with("- 他难过时："),
            "care" => l.starts_with("WHEN_USER_OVERTIRED=") || l.starts_with("- 他熬夜/不吃饭："),
            "praise" => l.starts_with("WHEN_USER_PRAISES=") || l.starts_with("- 用户夸你："),
            "humor" => l.starts_with("WHEN_USER_BAD_JOKE="),
            "disagreement" => l.starts_with("WHEN_ANGRY="),
            _ => false,
        })
    }).collect::<Vec<_>>().join("\n")
}

/// 获取角色示例或行为参考，由调用方决定怎样包装。
pub fn render_examples_block(config: &PersonaConfig, lang: &str) -> String {
    resolve_section(config, CharacterSection::Examples, lang)
}

/// Both tiers use behaviour rules; spoken references live in the sourced corpus.
pub fn render_examples_block_tiered(config: &PersonaConfig, lang: &str, _tier: CharacterBlockTier) -> String {
    render_examples_block(config, lang)
}

#[cfg(test)]
mod example_budget_tests {
    use super::*;
    #[test]
    fn dialogue_resources_follow_locale_and_keep_authored_overrides() {
        for config in [super::super::DEFAULT_PERSONA.clone()] {
            for (lang, identity, note, style) in [("zh-CN","身份","当前说话者","默认风格"),
                ("en-US","Identity","The selected speaker","Default Style"),("ja-JP","身元","現在の話者","デフォルトスタイル")] {
                let card = render_dialogue_card(&config,lang,&[]);
                assert!(card.contains(identity),"{lang}");
                assert!(render_dialogue_note(&config,lang).contains(note),"{lang}");
                assert!(render_style_preset_block(&config,lang).contains(style),"{lang}");
                let mut custom = config.clone(); custom.personality_definition = "User-authored preference 保留原文".into();
                assert!(render_dialogue_card(&custom,lang,&[]).contains("User-authored preference 保留原文"));
                assert!(!render_dialogue_note(&custom,lang).contains("User-authored preference"));
                assert_eq!(custom.personality_definition,"User-authored preference 保留原文");
            }
        }
    }
    use crate::persona::schemas::default_persona_for;

    #[test]
    fn static_dialogue_has_rules_but_no_authored_response_examples() {
        for character in ["uninstalled", "vivian", "nana"] {
            let config = default_persona_for(character);
            for lang in ["zh", "en", "ja"] {
                let full = render_examples_block_tiered(&config, lang, CharacterBlockTier::Full);
                assert!(!full.contains("**Example ") && !full.contains("Response:"));
                assert!(render_dialogue_seed_examples_localized(&config, &[], false, lang).is_none());
                assert!(render_dialogue_seed_examples_localized(&config, &[], true, lang).is_none());
            }
        }
    }

    #[test]
    fn persona_config_injects_executable_dials_instead_of_raw_weights() {
        let config = super::super::DEFAULT_PERSONA.clone();
        let block = render_persona_config_block_localized(&config, "zh");
        // 数字权重对模型没有可执行含义，且已由 expression → 心理学层消费
        assert!(!block.contains("TSUNDERE="), "数值权重不应进入提示词: {block}");
        assert!(!block.contains("CLINGY="));
        // 没有下游承接的两个维度改写成可执行措辞
        assert!(block.contains("[BEHAVIORAL_DIALS]"), "{block}");
        assert!(block.contains("RITUAL_DIAL") && block.contains("HABIT_DIAL"));

        let mut quiet = config.clone();
        quiet.expression.ritual = 0.1;
        quiet.expression.habit_awareness = 0.1;
        let quiet_block = render_persona_config_block_localized(&quiet, "zh");
        assert_ne!(quiet_block, block, "权重变化必须真正改变提示词");
        assert!(quiet_block.contains("不安排固定问候"), "{quiet_block}");
        assert!(quiet_block.contains("不追踪你的作息"), "{quiet_block}");
    }
}

/// 人设叙述段落统一第二人称；第一人称只属于记忆、台词和示例原文。
///
/// 同一张卡里混用第一人称叙述与第二人称指令，模型每轮都会在“扮演一个人”和
/// “执行一份说明”之间切换。内容压缩后更需要守卫：人设省下的 token 要留给真实
/// 召回和近期对话，而不是继续写长段预设。
#[cfg(test)]
mod persona_voice_tests {
    use super::*;
    use crate::persona::schemas::default_persona_for;

    static EN_FIRST_PERSON: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"\b(I|my|me|mine|myself)\b").expect("valid first-person matcher")
    });

    fn narrative_sections() -> [CharacterSection; 7] {
        [
            CharacterSection::Identity,
            CharacterSection::Personality,
            CharacterSection::Speech,
            CharacterSection::Background,
            CharacterSection::Interests,
            CharacterSection::Relationships,
            CharacterSection::Appearance,
        ]
    }

    #[test]
    fn character_narrative_sections_use_second_person_in_every_language() {
        for name in ["vivian", "nana"] {
            let config = default_persona_for(name);
            for lang in ["zh", "en", "ja"] {
                for section in narrative_sections() {
                    let body = strip_heading(&resolve_section(&config, section, lang));
                    let label = format!("{name}/{lang}/{section:?}");
                    match crate::pipeline::prompt_templates::language(lang) {
                        "en" => assert!(
                            !EN_FIRST_PERSON.is_match(&body),
                            "{label} must address the character in second person: {body}"
                        ),
                        "ja" => {
                            for marker in ["私", "僕", "俺", "あたし"] {
                                assert!(
                                    !body.contains(marker),
                                    "{label} must address the character in second person; found {marker}: {body}"
                                );
                            }
                        }
                        _ => assert!(
                            !body.contains('我'),
                            "{label} must address the character in second person: {body}"
                        ),
                    }
                }
            }
        }
    }

    #[test]
    fn persona_cards_stay_lean_across_languages() {
        for name in ["vivian", "nana"] {
            for (lang, max_chars) in [("zh", 5_000), ("en", 12_000), ("ja", 7_000)] {
                let card = render_dialogue_card(&default_persona_for(name), lang, &[]);
                assert!(
                    card.chars().count() <= max_chars,
                    "{name}/{lang} persona card is too long ({} chars > {max_chars}); \
                     spend the budget on recall and recent history instead",
                    card.chars().count()
                );
            }
        }
    }
}

/// 渲染风格约束块：场景模式 + 场景指令 + 禁忌 + 风格预设
///
/// 注：Voice Baseline（标志性台词）由 speech.md（Character 层）承载，这里不注入。
pub fn render_style_block(config: &PersonaConfig, scene_mode: SceneMode, lang: &str) -> String {
    let lang = crate::pipeline::prompt_modules::normalize_lang(lang);
    let mode_config = config.scene_modes.get(&scene_mode);

    let mut blocks: Vec<String> = Vec::new();

    let mode_header = crate::pipeline::prompt_modules::section_heading("performance_mode", lang);
    let instr_header = crate::pipeline::prompt_modules::section_heading("scene_instructions", lang);
    let nogo_header = crate::pipeline::prompt_modules::section_heading("no_go", lang);
    let (err_label, warn_label) = match lang {
        "zh" => ("错误", "警告"),
        "ja" => ("エラー", "警告"),
        _ => ("ERROR", "WARNING"),
    };

    blocks.push(format!("{}: {}", mode_header, scene_mode.as_str()));
    blocks.push(crate::pipeline::prompt_templates::text(lang, "scene_cues").to_owned());
    if let Some(mc) = mode_config {
        blocks.push(mc.description.clone());
    }
    blocks.push(String::new());

    if let Some(mc) = mode_config {
        if !mc.extra_instructions.is_empty() {
            blocks.push(instr_header.to_string());
            for instruction in &mc.extra_instructions {
                blocks.push(format!("- {}", instruction));
            }
            blocks.push(String::new());
        }
    }

    let active_taboos: Vec<_> = config.identity.taboos.iter().filter(|t| t.enabled).collect();
    if !active_taboos.is_empty() {
        blocks.push(nogo_header.to_string());
        for taboo in active_taboos {
            let prefix = if taboo.severity == "error" { err_label } else { warn_label };
            blocks.push(format!("{} {}", prefix, taboo.prompt_instruction));
        }
        blocks.push(String::new());
    }

    blocks.join("\n")
}

/// 渲染风格预设块（tone baseline），独立于场景模式，属于 Chat Style 框架层
pub fn render_style_preset_block(config: &PersonaConfig, lang: &str) -> String {
    let lang = crate::pipeline::prompt_modules::normalize_lang(lang);
    let preset_text = load_style_preset_localized(&config.style_preset, lang);
    if preset_text.is_empty() {
        String::new()
    } else {
        let header = crate::pipeline::prompt_modules::section_heading("style_preset", lang);
        format!("{}\n{}", header, preset_text)
    }
}

/// 渲染精简版风格约束（用于工具调用等精简场景）
pub fn render_short_style_block(config: &PersonaConfig, scene_mode: SceneMode, lang: &str) -> String {
    let mode_config = config.scene_modes.get(&scene_mode);
    let lang_norm = crate::pipeline::prompt_modules::normalize_lang(lang);

    let header = crate::pipeline::prompt_modules::section_heading("identity_short", lang);
    let identity_line = match lang_norm {
        "en" => format!("You are {}, who lives on the user's desktop.", config.identity.name),
        "ja" => format!("あなたは{}、ユーザーのデスクトップに住んでいる。", config.identity.name),
        _ => format!("你是{}，住在用户的电脑桌面上。", config.identity.name),
    };

    let mut lines: Vec<String> = vec![header.to_string(), identity_line];

    if let Some(mc) = mode_config {
        for inst in mc.extra_instructions.iter().take(2) {
            lines.push(format!("- {}", inst));
        }
    }

    lines.join("\n")
}

#[cfg(test)]
mod peer_block_tests {
    use super::filter_peer_blocks;

    const LINKS: &str = "# X · relationships\n\n与用户是平等朋友。\n\nVivian：欣赏她的行动力。<!-- peer:vivian -->\nClaude：喜欢得很直白。<!-- peer:claude -->\n群聊只接自己可见的消息。";

    #[test]
    fn line_tag_gates_only_its_own_line() {
        let kept = filter_peer_blocks(LINKS, |id| id == "claude");
        assert!(kept.contains("Claude：喜欢得很直白。"), "{kept}");
        assert!(!kept.contains("Vivian"), "{kept}");
        assert!(kept.contains("群聊只接自己可见的消息。"), "{kept}");
        assert!(kept.contains("与用户是平等朋友。"), "{kept}");
        assert!(!kept.contains("<!--"), "标记不得进入提示词: {kept}");
    }

    #[test]
    fn heading_tag_gates_the_whole_section() {
        let text = "# X · identity\n\n你叫 X。\n\n## 二创补写 <!-- peer:claude -->\n\n她私下叫 Claude「小克」。\n\n## 安静的底色\n\n话不多。";
        let absent = filter_peer_blocks(text, |_| false);
        assert!(!absent.contains("小克"), "{absent}");
        assert!(absent.contains("安静的底色"), "{absent}");
        assert!(absent.contains("你叫 X。"), "{absent}");
        let present = filter_peer_blocks(text, |_| true);
        assert!(present.contains("小克"), "{present}");
        assert!(present.contains("## 二创补写"), "{present}");
        assert!(!present.contains("<!--"), "{present}");
    }

    #[test]
    fn standalone_tag_gates_the_following_paragraph_only() {
        let text = "用户：你好\nX：你好。\n\n<!-- peer:claude -->\n用户：小克今天怎么样？\nX：她很好。\n\n用户：再见\nX：嗯。";
        let absent = filter_peer_blocks(text, |_| false);
        assert!(!absent.contains("小克"), "{absent}");
        assert!(absent.contains("用户：你好"), "{absent}");
        assert!(absent.contains("用户：再见"), "{absent}");
        let present = filter_peer_blocks(text, |_| true);
        assert!(present.contains("小克今天怎么样"), "{present}");
        assert!(!present.contains("<!--"), "{present}");
    }

    #[test]
    fn plain_text_without_markers_is_returned_unchanged() {
        let text = "没有任何标记的段落。\n\n第二段。";
        assert_eq!(filter_peer_blocks(text, |_| false), text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persona::schemas::default_persona_for;

    #[test]
    fn tool_chain_reference_is_not_reported_as_a_leaked_placeholder() {
        // `${result}` / `${step.2.result}` 是工具链语法示例，由 tool_call_manager 解析，
        // 不是没渲染的模板占位符——把它报成泄漏会让每个带工具示例的提示都刷一条 warn。
        assert!(check_text_for_leaks("多步工具链：用 ${result} 引用上一步输出").is_empty());
        assert_eq!(check_text_for_leaks("你好 {master_name}"), vec!["{master_name}".to_string()]);
    }

    #[test]
    fn scoped_growth_replaces_translated_seed_without_erasing_identity() {
        for character in ["custom-a", "custom-b"] {
            for lang in ["zh", "en", "ja"] {
                let mut config = default_persona_for(character);
                config.identity.name = format!("Pet-{character}");
                config.personality_definition = "## Core\nSteady presence.\n\n## Comfort <!-- growth:comfort -->\nOffer a quiet pat when sad.\n".into();
                let seed = "## Core\nSteady presence.\n\n## Comfort <!-- growth:comfort -->\nOffer a quiet pat when sad.\n";
                let filtered = filter_seed_scenes(seed, &["comfort"]);
                let comfort_header = seed.lines().find(|l| l.contains("growth:comfort")).unwrap();
                let plain = comfort_header.split(" <!--").next().unwrap();
                assert!(!filtered.contains(plain));
                assert!(filtered.contains(seed.lines().next().unwrap()));
                assert!(!filtered.contains("<!-- growth:"));
                assert!(filter_seed_scenes(seed, &[]).contains(plain));
                let entry = super::super::evolution::EvolutionEntry {
                    timestamp: 1.0, kind: "tone".into(), scope: "comfort".into(),
                    text: "Listen before offering solutions".into(), reason: "explicit feedback".into(),
                    support: 1, explicit_feedback: true,
                    evidence: vec![super::super::evolution::GrowthEvidence {
                        memory_id: "m1".into(), quote: "listen first".into(),
                        timestamp: 1.0, fingerprint: "source".into(),
                    }],
                };
                let grown = render_character_block_growing(&config, lang, CharacterBlockTier::Full, &[entry.clone()]);
                let dialogue = render_dialogue_card(&config, lang, &[entry.clone()]);
                assert!(dialogue.contains(&config.identity.name));
                assert!(!grown.contains("WHEN_USER_SAD="));
                let identity = resolve_section(&config, CharacterSection::Identity, lang);
                assert!(!identity.trim().is_empty());
                assert!(grown.contains(identity.trim()), "growth must preserve the actual identity and boundaries, not a removed config label");
                let mut custom = config;
                custom.personality_definition = "My explicitly edited personality".into();
                assert!(render_dialogue_card(&custom, lang, &[entry.clone()])
                    .contains("My explicitly edited personality"));
                assert!(render_character_block_growing(&custom, lang, CharacterBlockTier::Full, &[entry])
                    .contains("My explicitly edited personality"));
            }
        }
    }

    #[test]
    fn test_render_persona_flags_block_per_character() {
        let a = default_persona_for("custom-a");
        let b = default_persona_for("custom-b");
        let ra = render_persona_flags_block(&a, "zh");
        let rb = render_persona_flags_block(&b, "zh");
        assert!(ra.starts_with("[PERSONA_LOAD"));
        assert!(ra.ends_with("[/PERSONA_LOAD]"));
        assert!(rb.starts_with("[PERSONA_LOAD"));
        assert!(rb.ends_with("[/PERSONA_LOAD]"));
        assert!(ra.contains("ordinary kindness") && rb.contains("ordinary kindness"));
    }

    #[test]
    fn test_character_block_starts_with_perspective_not_config_flags() {
        let mut config = default_persona_for("custom-pet");
        config.identity.name = "CustomPet".into();
        let block = render_character_block(&config, "zh");
        assert!(block.starts_with("[CHARACTER PERSPECTIVE]"));
        assert!(!block.contains("[PERSONA_LOAD]"));
        assert!(block.contains("[PERSONA_PROTOCOL]"));
        assert!(block.contains("# CustomPet · 身份"));
    }

    #[test]
    fn scene_cue_matches_both_package_formats_and_skips_unrelated_turns() {
        let structured = "\
## [greeting]\n### 匹配样本\n早安 你好 嘿\n### 参考台词\n- 简单接住问候。\n\n\
## [playful]\n### 匹配样本\n蓝色大肥鱼 摸鱼\n### 参考台词\n- 轻轻顶一句就回到正题。\n";
        assert!(parse_and_match_scene_cue(structured, "zh", "蓝色大肥鱼又来了").contains("[SCENE CUE: playful]"));
        assert!(parse_and_match_scene_cue(structured, "zh", "嘿").contains("[SCENE CUE: greeting]"));
        assert!(parse_and_match_scene_cue(structured, "zh", "帮我看看这段代码").is_empty());

        let compact = "## greeting\n关键词：你好、早上好\n回应：早，今天想先从哪件小事开始？\n";
        assert!(parse_and_match_scene_cue(compact, "zh", "早上好呀").contains("今天想先从哪件小事开始"));
        assert!(parse_and_match_scene_cue(compact, "zh", "数据库报错了").is_empty());
    }

    #[test]
    fn package_flag_hints_and_behavior_cues_avoid_protocol_tags() {
        let vivian = default_persona_for("vivian");
        let hints = render_package_flag_hints(&vivian, "zh");
        assert!(!hints.contains("[PERSONA_LOAD]"));
        assert!(!hints.contains("IDENTITY_VIVIAN"));

        let deepseek = default_persona_for("deepseek");
        let cues = render_persona_behavior_cues(&deepseek, "zh");
        assert!(!cues.contains("【PERSONA_CONFIG】"));
        assert!(!cues.contains("TSUNDERE"));
        if !cues.is_empty() {
            assert!(cues.contains("when tool fails"));
        }
    }

    #[test]
    fn test_tiered_block_compact_trims_intro_sections() {
        let mut config = default_persona_for("custom-pet");
        config.identity.name = "CustomPet".into();
        config.background_definition = "Lives on a sunny desk.".into();
        config.appearance_definition = "Wears a soft scarf.".into();
        config.speech_definition = "Speaks clearly and concisely.".into();
        let full = render_character_block_tiered(&config, "zh", CharacterBlockTier::Full);
        let compact = render_character_block_tiered(&config, "zh", CharacterBlockTier::Compact);

        // 完整档包含自我介绍型段落，精简档裁掉
        assert!(full.contains("# CustomPet · 背景"));
        assert!(full.contains("# CustomPet · 外观"));
        assert!(!compact.contains("# CustomPet · 背景"));
        assert!(!compact.contains("# CustomPet · 外观"));

        // 核心段落两档都保留
        assert!(compact.contains("# CustomPet · 身份"));
        assert!(compact.contains("# CustomPet · 说话方式"));
        assert!(compact.starts_with("[CHARACTER PERSPECTIVE]"));
        assert!(!compact.contains("[PERSONA_LOAD]"));

        // 精简档应显著短于完整档
        assert!(compact.len() < full.len());
    }

    /// `LanguageStyle` 的每个字段都必须在角色块里真正渲染出来：定义了、有默认值、
    /// 可被卡片覆盖，却没有任何读取方的字段是完全静默的——不报错、不告警。
    /// 这类失效只能靠断言钉住。
    #[test]
    fn test_language_style_block_is_rendered_into_character_block() {
        let config = default_persona_for("vivian");

        let block = render_language_style_block(&config);
        assert!(block.starts_with("[LANGUAGE_STYLE]"), "缺块标记: {block}");
        assert!(block.ends_with("[/LANGUAGE_STYLE]"));
        assert!(block.contains("CATCHPHRASES"), "口头禅行缺失");
        assert!(block.contains("lol"), "默认口头禅内容缺失");
        assert!(block.contains("LENGTH_BIAS"), "长度偏好行缺失");
        assert!(block.contains("ONE_QUESTION"), "提问数约束行缺失");

        // 关闭语气词 → 该行消失（关闭项不占 token）
        let mut off = default_persona_for("vivian");
        off.language_style.use_sentence_final_particles = false;
        assert!(!render_language_style_block(&off).contains("SENTENCE_FINAL"));

        // 关键：必须真的拼进 Character 块——这才是当初断掉的那一环
        let full = render_character_block_tiered(&config, "zh", CharacterBlockTier::Full);
        assert!(
            full.contains("[LANGUAGE_STYLE]"),
            "Character 块未注入语言风格块（回归）"
        );
    }

    /// 「无口 / 无表情」是一层低权重底色：仅在角色配置显式开启 `quiet_delivery` 时注入，
    /// 且不得改动既有语言风格参数或波及未开启的角色。
    #[test]
    fn quiet_delivery_is_a_single_opt_in_line_when_enabled() {
        let mut quiet = default_persona_for("custom-quiet");
        quiet.language_style.quiet_delivery = true;
        quiet.language_style.response_length_bias = "short".into();
        quiet.language_style.catchphrases.clear();
        quiet.language_style.preferred_sentence_final_particles.clear();
        quiet.language_style.max_consecutive_questions = 1;
        for lang in ["zh", "en", "ja"] {
            let block = render_language_style_block_localized(&quiet, lang);
            assert_eq!(block.matches("QUIET_DELIVERY").count(), 1, "{lang}: 应恰好一行");
            assert!(!block.lines().any(|l| l.trim().is_empty()), "{lang}: 空行");
        }
        // 三语模板都存在且真的拼进 Character 块
        for lang in ["zh", "en", "ja"] {
            let full = render_character_block_tiered(&quiet, lang, CharacterBlockTier::Full);
            assert!(full.contains("QUIET_DELIVERY"), "{lang}: 未注入 Character 块");
        }
        for id in ["custom-a", "custom-b", "custom-c"] {
            let other = default_persona_for(id);
            assert!(!other.language_style.quiet_delivery, "{id}: 默认不应开启");
            assert!(!render_language_style_block(&other).contains("QUIET_DELIVERY"), "{id}");
        }
    }

    #[test]
    fn test_tier_from_relationship_stage() {
        // 认识之后即切精简档：Background/Interests/Appearance 属于初见面内容，
        // 静态前缀每轮都带只是白占动态区预算。
        assert_eq!(CharacterBlockTier::from_relationship_stage(0), CharacterBlockTier::Full);
        assert_eq!(CharacterBlockTier::from_relationship_stage(1), CharacterBlockTier::Compact);
        assert_eq!(CharacterBlockTier::from_relationship_stage(2), CharacterBlockTier::Compact);
        assert_eq!(CharacterBlockTier::from_relationship_stage(4), CharacterBlockTier::Compact);
    }

    #[test]
    fn test_check_text_no_leaks() {
        assert!(check_text_for_leaks("正常文本没有占位符").is_empty());
        assert!(check_text_for_leaks("").is_empty());
    }

    #[test]
    fn test_check_text_finds_placeholder() {
        let leaks = check_text_for_leaks("你好 {master}，欢迎使用");
        assert_eq!(leaks, vec!["{master}".to_string()]);
    }

    #[test]
    fn test_check_text_finds_multiple_placeholders() {
        let leaks = check_text_for_leaks("{name} 今年 {age} 岁");
        assert_eq!(leaks.len(), 2);
        assert!(leaks.contains(&"{name}".to_string()));
        assert!(leaks.contains(&"{age}".to_string()));
    }

    #[test]
    fn test_check_text_ignores_double_brace_escape() {
        // `{{name}}` 是转义形式，不应被检测为占位符泄露
        let leaks = check_text_for_leaks("使用 {{name}} 转义");
        assert!(leaks.is_empty(), "双花括号转义不应被检测: {:?}", leaks);
    }

    #[test]
    fn test_check_text_ignores_non_identifier_braces() {
        // `{0}` / `{123}` 不匹配（首字符必须是字母或下划线）
        let leaks = check_text_for_leaks("索引 {0} 和 {123}");
        assert!(leaks.is_empty(), "数字开头不应匹配: {:?}", leaks);
    }

    #[test]
    fn test_check_text_underscore_identifier() {
        let leaks = check_text_for_leaks("变量 {_user_name} 值");
        assert_eq!(leaks, vec!["{_user_name}".to_string()]);
    }

    #[test]
    fn test_check_messages_system_role_only() {
        let messages = vec![
            ChatMessage::system("你好 {master}"),
            ChatMessage::user("我的 JSON 是 {\"key\": \"value\"}"),
            ChatMessage::assistant("回复 {something}"),
        ];
        // 只扫描 system role：user/assistant 的 {...} 不算泄露
        // 注意：此函数在 test 模式下会 panic，所以我们用 std::panic::catch_unwind
        let result = std::panic::catch_unwind(|| {
            check_messages_for_leaks(&messages, "test_context")
        });
        assert!(result.is_err(), "system role 有 {{master}} 应在 test 模式 panic");
    }

    #[test]
    fn test_check_messages_no_leaks_no_panic() {
        let messages = vec![
            ChatMessage::system("正常 system 消息"),
            ChatMessage::user("用户消息 {not_scanned}"),
        ];
        // 无泄露，不应 panic
        check_messages_for_leaks(&messages, "");
    }

    #[test]
    fn test_check_messages_empty() {
        check_messages_for_leaks(&[], "");
    }

    #[test]
    fn test_check_text_strict_no_panic() {
        // 无占位符时不 panic
        check_text_for_leaks_strict("正常文本", "");
    }
}
