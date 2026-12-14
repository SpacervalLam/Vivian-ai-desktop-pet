use serde::Deserialize;
use std::sync::OnceLock;

#[derive(Deserialize)]
struct Entry {
    name: String,
    target: String,
    aliases: Vec<String>,
    usage: String,
    args: Vec<String>,
    detail: Vec<String>,
}

fn catalogue() -> &'static [Entry] {
    static COMMANDS: OnceLock<Vec<Entry>> = OnceLock::new();
    COMMANDS.get_or_init(|| {
        serde_json::from_str(include_str!("../../../src/workSlashCommands.json"))
            .expect("invalid work slash command catalogue")
    })
}

fn lookup(name: &str) -> Option<&'static Entry> {
    catalogue().iter().find(|entry| {
        entry.name.eq_ignore_ascii_case(name)
            || entry.aliases.iter().any(|alias| alias.eq_ignore_ascii_case(name))
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action<'a> {
    Message,
    Local(&'static str, &'a str),
    Model(&'static str, &'a str),
    GoalStart(&'a str),
    GoalResume,
    PlanStart(&'a str),
    PlanApprove,
    Unknown(&'a str),
}

impl Action<'_> {
    pub(super) fn is_command_turn(self) -> bool {
        matches!(self, Self::Local(..) | Self::Model(..) | Self::Unknown(..))
    }

    pub(super) fn requires_model(self) -> bool {
        !matches!(self, Self::Local(..) | Self::Unknown(..))
    }
}

pub(super) fn parse(text: &str) -> Action<'_> {
    let Some(body) = text.trim().strip_prefix('/') else { return Action::Message };
    let end = body.find(char::is_whitespace).unwrap_or(body.len());
    let name = &body[..end];
    let arg = body[end..].trim();
    if name.is_empty() {
        return if arg.is_empty() { Action::Local("help", "") } else { Action::Message };
    }
    if !name.as_bytes()[0].is_ascii_alphabetic()
        || !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Action::Message;
    }
    let Some(entry) = lookup(name) else { return Action::Unknown(name) };
    let name = entry.name.as_str();
    match name {
        "goal" => match arg.to_ascii_lowercase().as_str() {
            "resume" | "继续" => Action::GoalResume,
            "" | "status" | "状态" | "pause" | "暂停" | "clear" | "清除" | "-clear" | "edit" => Action::Local(name, arg),
            _ if arg.split_whitespace().next().is_some_and(|word| word.eq_ignore_ascii_case("edit")) => Action::Local(name, arg),
            _ => Action::GoalStart(arg),
        },
        "plan" => match arg.to_ascii_lowercase().as_str() {
            "" | "on" | "off" | "-off" | "status" => Action::Local(name, arg),
            "approve" | "-approve" => Action::PlanApprove,
            _ => Action::PlanStart(arg),
        },
        "compact" if arg.is_empty() => Action::Model(name, arg),
        "memory" if matches!(arg, "提炼" | "-distill" | "重试") => Action::Model(name, arg),
        _ => Action::Local(name, arg),
    }
}

pub(super) fn help(arg: &str) -> Result<String, String> {
    if arg.is_empty() {
        return Ok(catalogue().iter().map(|entry| format!("- `{}` · {}", entry.usage, entry.detail[0]))
            .collect::<Vec<_>>().join("\n"));
    }
    let name = arg.strip_prefix('/').unwrap_or(arg);
    let entry = lookup(name).ok_or_else(|| format!("未知命令 /{name}。输入 /help 查看命令列表。"))?;
    let mut detail = format!("`{}` · {}", entry.usage, entry.detail[0]);
    if !entry.args.is_empty() {
        let examples = entry.args.iter().map(|arg| format!("`/{} {}`", entry.name, arg.trim_end()))
            .collect::<Vec<_>>().join("、");
        detail.push_str(&format!("\n\n可用操作：{examples}"));
    }
    if entry.target == "app" { detail.push_str("\n\n在办公输入框中使用。"); }
    Ok(detail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_actions_without_confusing_paths_or_unicode_with_commands() {
        assert_eq!(parse(" /GOAL\t保持大小写\n继续 "), Action::GoalStart("保持大小写\n继续"));
        assert_eq!(parse("/goal EDIT New Title"), Action::Local("goal", "EDIT New Title"));
        assert_eq!(parse("/goal -clear"), Action::Local("goal", "-clear"));
        assert_eq!(parse("/goal resume"), Action::GoalResume);
        assert_eq!(parse("/plan Draft a memo"), Action::PlanStart("Draft a memo"));
        assert_eq!(parse("/plan approve"), Action::PlanApprove);
        assert_eq!(parse("/permission read_only"), Action::Local("permissions", "read_only"));
        assert_eq!(parse("/compact"), Action::Model("compact", ""));
        assert!(parse("/compact").requires_model());
        assert!(!parse("/status").requires_model());
        assert!(!parse("/rename Planning session").requires_model());
        assert!(!parse("/mcp").requires_model());
        assert_eq!(parse("/reasoning"), Action::Local("model", ""));
        assert_eq!(parse("/"), Action::Local("help", ""));
        for text in ["/tmp/brief.md", "/检查", "/opt/tool --arg", "review /goal"] {
            assert_eq!(parse(text), Action::Message);
        }
    }

    #[test]
    fn help_covers_the_catalogue_and_aliases() {
        let all = help("").unwrap();
        for entry in catalogue() {
            assert!(all.contains(&entry.usage));
            assert!(help(&entry.name).unwrap().contains(&entry.usage));
            for alias in &entry.aliases {
                assert_eq!(help(alias), help(&entry.name));
            }
        }
    }
}
