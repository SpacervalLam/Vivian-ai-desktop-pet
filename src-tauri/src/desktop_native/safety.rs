//! Desktop safety classification: multilingual risky controls, currency/price
//! detection, safe/risky key chords, sequence risk analysis, and Windows
//! terminal/command-running application detection.
use once_cell::sync::Lazy;
use regex::Regex;

/// English risky verbs/nouns that commit external, destructive, financial, or credential actions.
static RISKY_EN: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)\b(?:send(?:s|ing)?|delet(?:e|es|ing)|remov(?:e|es|ing)|eras(?:e|es|ing)|empt(?:y|ies|ying)|clear(?:s|ing)?|pay(?:s|ing|ment)?|purchas(?:e|es|ing)|buy(?:s|ing)?|submit(?:s|ting)?|transfer(?:s|ring)?|publish(?:es|ing)?|post(?:s|ing)?|expedit(?:e|es|ing)|checkout|subscrib(?:e|es|ing)|unsubscrib(?:e|es|ing)|order(?:s|ing)?|authoriz(?:e|es|ing)|sign\s+in|upload(?:s|ing)?|share(?:s|ing)?|format(?:s|ting)?|password|passcode|credential|card\s+number|security\s+code|otp)\b",
    )
    .unwrap()
});

/// English label-only risky words (excludes password/passcode links such as "Forgot password?").
static RISKY_EN_LABEL: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)\b(?:send(?:s|ing)?|delet(?:e|es|ing)|remov(?:e|es|ing)|eras(?:e|es|ing)|empt(?:y|ies|ying)|pay(?:s|ing|ment)?|purchas(?:e|es|ing)|buy(?:s|ing)?|submit(?:s|ting)?|transfer(?:s|ring)?|publish(?:es|ing)?|post(?:s|ing)?|expedit(?:e|es|ing)|checkout|subscrib(?:e|es|ing)|unsubscrib(?:e|es|ing)|order|authoriz(?:e|es|ing)|upload|format)\b",
    )
    .unwrap()
});

/// Multilingual risky verbs (Spanish, French, German, Portuguese, Italian, Russian, Dutch).
static RISKY_INTL: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)\b(?:env[ií](?:ar|a|e|o|en)|pag(?:ar|a|ue|o)|elimin(?:ar|a|e)|borr(?:ar|a|e)|compr(?:ar|a|e)|transferir|public(?:ar|a|ue)|envoy(?:er|ez)|envoie|soumet(?:tre|tez|s)?|pa(?:yer|yez|ye|ie)|supprim(?:er|ez|e)|effac(?:er|ez|e)|achet(?:er|ez)|achète|publi(?:er|ez|e)|virement|transférer|(?:ab)?send(?:en|e)|(?:ab)?schick(?:en|e)|einreichen|bezahl(?:en|e)|lösch(?:en|e)|entfern(?:en|e)|kauf(?:en|e)|veröffentlich(?:en|e)|überweis(?:en|e)|submet(?:er|a|e)|exclu(?:ir|a|i)|apag(?:ar|a|ue)|invi(?:are|a|i)|cancell(?:are|a)|acquist(?:are|a)|отправ(?:ить|ь|ьте)|удал(?:ить|и|ите)|оплат(?:ить|и|ите)|куп(?:ить|и|ите)|опубликовать|verzend(?:en|knop)?|verwijder(?:en|knop)?|betaal(?:knop)?|betalen|kopen|publiceer)\b",
    )
    .unwrap()
});

/// Confirm/commit words that only count on pressable controls (not static text or titles).
static CONFIRM_WORDS: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)\b(?:confirm(?:s|ing|ation)?|confirm(?:ar|a|e|er|ez)|valid(?:er|ez)|bestätig(?:en|e)|conferm(?:are|a)|подтверд(?:ить|и|ите)|bevestig(?:en|knop)?|akkoord)\b",
    )
    .unwrap()
});

/// Currency / price marker (e.g. "+¥30", "$5", "USD 12", "30元", "30块", "30円", "1,000원").
/// Avoids false positives on "元素" (element).
static PRICE_PATTERN: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?:[$¥￥€£₩₹]|(?i:\b(?:USD|EUR|CNY|RMB|JPY|GBP)\s?))\d|\d(?:[\d,.]*\d)?\s?(?:[€£¥￥₩₹]|元|円|원|块|(?i:\b(?:USD|EUR|CNY|RMB|JPY|GBP)\b))",
    )
    .unwrap()
});

static POST_WORD: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)^post(?:s|ing)?$").unwrap());

static END_PROCESS: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)\b(?:end|kill|terminate)\s*(?:task|process)\b").unwrap()
});

const RISKY_CJK_SUBSTRINGS: &[&str] = &[
    "结束任务", "结束进程", "终止进程", "結束工作", "結束處理程序", "タスクの終了", "プロセスの終了",
    "支付", "付款", "付费", "付費", "转账", "轉帳", "收银", "收銀", "结算", "結算", "下单", "下單",
    "购买", "購買", "加急", "充值", "续费", "續費", "订阅", "訂閱", "开通", "開通", "清空", "移除",
    "发送", "發送", "送出", "发布", "發布", "提交", "密码", "密碼", "验证码", "驗證碼", "银行卡",
    "銀行卡", "授权", "授權", "登录", "登錄", "上传", "上傳", "分享", "永久", "格式化", "支払",
    "購入", "削除", "送信", "振込", "パスワード", "決済", "投稿", "公開", "注文", "認証", "提出",
    "제출", "전송", "보내기", "결제", "지불", "삭제", "구매", "게시", "송금", "주문",
];

const CONFIRM_CJK_SUBSTRINGS: &[&str] = &["确认", "確認", "确定", "確定", "확인"];

const TERMINAL_TITLE_HINTS: &[&str] = &[
    "terminal",
    "powershell",
    "cmd.exe",
    "command prompt",
    "命令提示符",
    "终端",
    "終端",
    "命令行",
    "console",
    "git bash",
    "wsl",
    "mingw",
];

fn contains_risky_cjk(text: &str) -> bool {
    if RISKY_CJK_SUBSTRINGS.iter().any(|w| text.contains(w)) {
        return true;
    }
    // Match 删除 / 刪除 except in 删除线 / 刪除線 (strikethrough formatting button).
    for (needle, safe) in [("删除", "删除线"), ("刪除", "刪除線")] {
        let cleaned = text.replace(safe, "");
        if cleaned.contains(needle) {
            return true;
        }
    }
    false
}

fn contains_price(text: &str) -> bool {
    let cleaned = text.replace("元素", "");
    PRICE_PATTERN.is_match(&cleaned)
}

fn is_non_pressable_role(control_type: &str) -> bool {
    let role = control_type.trim().to_ascii_lowercase();
    matches!(
        role.as_str(),
        "text"
            | "static text"
            | "edit"
            | "document"
            | "text field"
            | "text area"
            | "search field"
            | "heading"
            | "文本"
            | "静态文本"
            | "编辑"
            | "文档"
            | "文本栏"
            | "文本框"
            | "标题"
    )
}

fn is_listed_role(control_type: &str) -> bool {
    let role = control_type.trim().to_ascii_lowercase();
    matches!(
        role.as_str(),
        "list item"
            | "listitem"
            | "data item"
            | "dataitem"
            | "tree item"
            | "treeitem"
            | "row"
            | "cell"
            | "list"
            | "table"
            | "hyperlink"
            | "link"
            | "行"
            | "单元格"
            | "列表"
            | "列表项"
            | "表格"
            | "链接"
            | "超链接"
    )
}

/// General sensitive-text check for window titles, step titles, and automation IDs.
pub fn sensitive_context_text(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    contains_risky_cjk(trimmed)
        || TERMINAL_TITLE_HINTS.iter().any(|h| lower.contains(h))
        || RISKY_EN.is_match(trimmed)
        || RISKY_INTL.is_match(trimmed)
}

/// Role-aware risky control check (for buttons, menu items, links, split buttons, etc.).
/// Catches risky verbs, confirm buttons, and price-bearing action buttons like "加急 +¥30".
pub fn is_risky_control(name: &str, automation_id: &str, control_type: &str, is_password: bool) -> bool {
    if is_password {
        return true;
    }
    let combined = format!("{} {}", name.trim(), automation_id.trim());
    if combined.trim().is_empty() {
        return false;
    }
    if contains_risky_cjk(&combined) || END_PROCESS.is_match(name) {
        return true;
    }
    let pressable = !is_non_pressable_role(control_type);
    if pressable {
        if CONFIRM_CJK_SUBSTRINGS.iter().any(|w| name.contains(w)) || CONFIRM_WORDS.is_match(name) {
            return true;
        }
        if !is_listed_role(control_type) && contains_price(name) {
            return true;
        }
    }
    let words: Vec<&str> = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    if let Some(&first) = words.first() {
        if RISKY_EN_LABEL.is_match(first) || RISKY_INTL.is_match(first) {
            return true;
        }
    }
    if words.len() <= 2 && words.iter().any(|w| RISKY_EN_LABEL.is_match(w) || RISKY_INTL.is_match(w)) {
        return true;
    }
    if words.len() <= 4
        && words
            .iter()
            .any(|w| !POST_WORD.is_match(w) && (RISKY_EN_LABEL.is_match(w) || RISKY_INTL.is_match(w)))
    {
        return true;
    }
    // Check automation_id for explicit risky tokens (e.g. "btnSubmit", "pay_now", "deleteBtn")
    if !automation_id.trim().is_empty() {
        let split_id = split_camel_and_snake(automation_id);
        if RISKY_EN.is_match(&split_id) || END_PROCESS.is_match(&split_id) {
            return true;
        }
    }
    false
}

fn split_camel_and_snake(id: &str) -> String {
    let mut out = String::with_capacity(id.len() + 8);
    let mut prev_lower = false;
    for ch in id.chars() {
        if ch == '_' || ch == '-' || ch == '.' {
            out.push(' ');
            prev_lower = false;
        } else {
            if prev_lower && ch.is_uppercase() {
                out.push(' ');
            }
            out.push(ch);
            prev_lower = ch.is_lowercase();
        }
    }
    out
}

/// Normalize a key chord string into canonical modifier order + lowercase key name.
pub fn normalize_chord(chord: &str) -> Result<String, String> {
    let trimmed = chord.trim();
    if trimmed.is_empty() {
        return Err("Key chord cannot be empty".into());
    }
    let parts: Vec<&str> = trimmed.split('+').map(str::trim).collect();
    if parts.iter().any(|p| p.is_empty()) {
        return Err(format!("Invalid key chord: {chord}"));
    }
    let (mods, key_raw) = parts.split_at(parts.len() - 1);
    let mut has_super = false;
    let mut has_ctrl = false;
    let mut has_alt = false;
    let mut has_shift = false;
    for m in mods {
        match m.to_ascii_lowercase().as_str() {
            "win" | "meta" | "super" | "super_l" | "cmd" | "command" => has_super = true,
            "ctrl" | "control" | "control_l" | "control_r" => has_ctrl = true,
            "alt" | "alt_l" | "alt_r" | "option" | "opt" => has_alt = true,
            "shift" | "shift_l" | "shift_r" => has_shift = true,
            other => return Err(format!("Unknown modifier: {other}")),
        }
    }
    let key = match key_raw[0].to_ascii_lowercase().as_str() {
        "return" => "enter".to_string(),
        "escape" => "esc".to_string(),
        "del" => "delete".to_string(),
        "page_up" => "pageup".to_string(),
        "page_down" => "pagedown".to_string(),
        other => other.to_string(),
    };
    let mut out = Vec::new();
    if has_super {
        out.push("super");
    }
    if has_ctrl {
        out.push("ctrl");
    }
    if has_alt {
        out.push("alt");
    }
    if has_shift {
        out.push("shift");
    }
    out.push(&key);
    Ok(out.join("+"))
}

const SAFE_MODIFIER_CHORDS: &[&str] = &[
    "ctrl+a",
    "ctrl+c",
    "ctrl+x",
    "ctrl+v",
    "ctrl+y",
    "ctrl+z",
    "ctrl+f",
    "ctrl+g",
    "ctrl+shift+z",
    "ctrl+shift+g",
    "ctrl+left",
    "ctrl+right",
    "ctrl+up",
    "ctrl+down",
    "ctrl+home",
    "ctrl+end",
    "ctrl+pageup",
    "ctrl+pagedown",
    "ctrl+shift+left",
    "ctrl+shift+right",
    "ctrl+shift+up",
    "ctrl+shift+down",
    "ctrl+shift+home",
    "ctrl+shift+end",
    "shift+tab",
    "shift+left",
    "shift+right",
    "shift+up",
    "shift+down",
    "shift+home",
    "shift+end",
    "shift+pageup",
    "shift+pagedown",
    "alt+left",
    "alt+right",
    "alt+up",
    "alt+down",
];

/// Returns `Some(reason)` if a key chord requires user confirmation.
/// Uses an allowlist for modifier chords so unknown system/app shortcuts always ask.
pub fn risky_chord_reason(chord: &str, focus_in_edit: bool) -> Option<String> {
    let norm = match normalize_chord(chord) {
        Ok(n) => n,
        Err(_) => return Some(format!("unreadable key chord '{chord}'")),
    };
    if norm.starts_with("super+") || norm == "super" {
        return Some(format!("system key '{norm}'"));
    }
    match norm.as_str() {
        "alt+f4" => return Some("closes the window (alt+f4)".into()),
        "ctrl+w" => return Some("closes the tab or window (ctrl+w)".into()),
        "ctrl+q" => return Some("quits the application (ctrl+q)".into()),
        "ctrl+enter" => return Some("may send or submit (ctrl+enter)".into()),
        "shift+delete" => return Some("permanently deletes (shift+delete)".into()),
        "ctrl+shift+delete" => return Some("clears data or deletes (ctrl+shift+delete)".into()),
        "ctrl+`" | "ctrl+grave" | "ctrl+shift+`" | "ctrl+shift+grave" | "alt+f12" => {
            return Some(format!("may open a terminal pane ({norm})"));
        }
        "delete" if !focus_in_edit => return Some("delete pressed outside an edit field".into()),
        _ => {}
    }
    if !norm.contains('+') {
        return None;
    }
    if SAFE_MODIFIER_CHORDS.contains(&norm.as_str()) {
        return None;
    }
    // Single shifted printable ASCII character (e.g. shift+a, shift+1) is plain typing.
    if let Some(rest) = norm.strip_prefix("shift+") {
        if rest.len() == 1 && rest.as_bytes()[0].is_ascii_graphic() {
            return None;
        }
    }
    Some(format!("shortcut '{norm}' is not in the harmless editing allowlist"))
}

/// Checks whether a normalized key chord selects all text.
pub fn is_select_all_chord(chord: &str) -> bool {
    normalize_chord(chord).is_ok_and(|n| matches!(n.as_str(), "ctrl+a" | "super+a"))
}

/// Checks whether a normalized key chord deletes content.
pub fn is_delete_chord(chord: &str) -> bool {
    normalize_chord(chord).is_ok_and(|n| {
        matches!(
            n.as_str(),
            "delete" | "backspace" | "ctrl+backspace" | "ctrl+delete" | "shift+delete"
        )
    })
}

/// Checks whether a normalized key chord moves keyboard focus blindly.
pub fn is_focus_move_chord(chord: &str) -> bool {
    normalize_chord(chord).is_ok_and(|n| matches!(n.as_str(), "tab" | "shift+tab"))
}

/// Checks whether a normalized key chord activates whatever currently has keyboard focus.
pub fn is_focus_activate_chord(chord: &str) -> bool {
    normalize_chord(chord).is_ok_and(|n| matches!(n.as_str(), "enter" | "space"))
}

/// Check Windows executable PE header subsystem (`IMAGE_SUBSYSTEM_WINDOWS_CUI == 3`).
pub fn pe_is_console_subsystem(path: &std::path::Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut dos = [0u8; 64];
    if file.read_exact(&mut dos).is_err() || &dos[0..2] != b"MZ" {
        return false;
    }
    let pe_offset = u32::from_le_bytes([dos[60], dos[61], dos[62], dos[63]]) as u64;
    if file.seek(SeekFrom::Start(pe_offset)).is_err() {
        return false;
    }
    let mut header = [0u8; 94];
    if file.read_exact(&mut header).is_err() || &header[0..4] != b"PE\0\0" {
        return false;
    }
    let subsystem = u16::from_le_bytes([header[92], header[93]]);
    subsystem == 3 // IMAGE_SUBSYSTEM_WINDOWS_CUI
}

#[cfg(windows)]
pub mod windows_commands {
    use super::pe_is_console_subsystem;
    use std::collections::{HashMap, HashSet};
    use std::path::Path;
    use windows::Win32::Foundation::{CloseHandle, HWND};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetWindowThreadProcessId};

    const TERMINAL_WINDOW_CLASSES: &[&str] = &[
        "consolewindowclass",
        "pseudoconsolewindow",
        "cascadia_hosting_window_class",
        "mintty",
        "putty",
        "virtualconsoleclass",
    ];

    const ALWAYS_COMMAND_EXES: &[&str] = &[
        "cmd",
        "powershell",
        "pwsh",
        "powershell_ise",
        "wt",
        "windowsterminal",
        "conhost",
        "openconsole",
        "wsl",
        "bash",
        "ubuntu",
        "debian",
        "kali-linux",
        "git-bash",
        "mintty",
        "putty",
        "conemu",
        "conemu64",
        "alacritty",
        "wezterm-gui",
        "tabby",
        "hyper",
        "mobaxterm",
    ];

    const CONSOLE_HOST_EXES: &[&str] = &["conhost", "openconsole", "winpty-agent"];

    const IDE_HOST_EXES: &[&str] = &[
        "code",
        "code - insiders",
        "vscodium",
        "cursor",
        "windsurf",
        "zed",
        "devenv",
        "idea64",
        "pycharm64",
        "webstorm64",
        "goland64",
        "clion64",
        "rider64",
        "rustrover64",
        "datagrip64",
    ];

    fn window_class_lower(hwnd: HWND) -> String {
        let mut buf = [0u16; 256];
        let n = unsafe { GetClassNameW(hwnd, &mut buf) };
        if n <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..n as usize]).to_ascii_lowercase()
    }

    fn process_image_path(pid: u32) -> Option<String> {
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut buf = [0u16; 1024];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_WIN32,
                windows::core::PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
            .is_ok();
            let _ = CloseHandle(handle);
            ok.then(|| String::from_utf16_lossy(&buf[..len as usize]))
        }
    }

    fn exe_stem_lower(path_or_name: &str) -> String {
        Path::new(path_or_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(path_or_name)
            .trim()
            .to_ascii_lowercase()
    }

    /// Detect whether `pid` (e.g. an IDE process) currently owns a ConPTY / pseudo-console descendant.
    fn process_hosts_conpty(target_pid: u32) -> bool {
        let snapshot = match unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) } {
            Ok(h) => h,
            Err(_) => return false,
        };
        let mut parent_of: HashMap<u32, u32> = HashMap::new();
        let mut console_hosts: Vec<u32> = Vec::new();
        unsafe {
            let mut entry = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            if Process32FirstW(snapshot, &mut entry).is_ok() {
                loop {
                    let pid = entry.th32ProcessID;
                    let ppid = entry.th32ParentProcessID;
                    parent_of.insert(pid, ppid);
                    let end = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
                    if CONSOLE_HOST_EXES.contains(&exe_stem_lower(&name).as_str()) {
                        console_hosts.push(pid);
                    }
                    if Process32NextW(snapshot, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snapshot);
        }
        for host_pid in console_hosts {
            let mut cur = parent_of.get(&host_pid).copied();
            let mut visited = HashSet::new();
            for _ in 0..8 {
                let Some(p) = cur else { break };
                if p == target_pid {
                    return true;
                }
                if !visited.insert(p) {
                    break;
                }
                cur = parent_of.get(&p).copied();
            }
        }
        false
    }

    /// Returns `Some(reason)` if the window is a terminal, shell, Run dialog, console binary,
    /// or IDE with an active ConPTY terminal pane.
    pub fn command_window_reason(hwnd: HWND) -> Option<String> {
        let class = window_class_lower(hwnd);
        if TERMINAL_WINDOW_CLASSES.contains(&class.as_str()) {
            return Some(format!("terminal window class ({class})"));
        }
        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        if pid == 0 {
            return None;
        }
        let path = process_image_path(pid)?;
        let stem = exe_stem_lower(&path);
        if class == "#32770" && stem == "explorer" {
            return Some("Windows Explorer system/Run dialog".into());
        }
        if ALWAYS_COMMAND_EXES.contains(&stem.as_str()) {
            return Some(format!("command/terminal executable ({stem})"));
        }
        if pe_is_console_subsystem(Path::new(&path)) {
            return Some(format!("console subsystem executable ({stem})"));
        }
        if IDE_HOST_EXES.contains(&stem.as_str()) && process_hosts_conpty(pid) {
            return Some(format!("IDE hosting an active terminal session ({stem})"));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn risky_controls_catch_multilingual_prices_and_confirm_without_false_positives() {
        assert!(is_risky_control("支付订单", "", "button", false));
        assert!(is_risky_control("加急 +¥30", "", "button", false));
        assert!(is_risky_control("Pay $19.99", "", "button", false));
        assert!(is_risky_control("30元 立即开通", "", "button", false));
        assert!(is_risky_control("Enviar el formulario", "", "button", false));
        assert!(is_risky_control("确定", "", "button", false));
        assert!(is_risky_control("Confirm", "", "button", false));
        assert!(is_risky_control("OK", "btnSubmitOrder", "button", false));
        assert!(is_risky_control("Password", "", "edit", true));
        assert!(is_risky_control("结束任务", "", "button", false));
        assert!(is_risky_control("End task", "", "button", false));
        assert!(is_risky_control("", "btnEndProcess", "button", false));

        // Strikethrough formatting button must not trigger delete.
        assert!(!is_risky_control("删除线", "", "button", false));
        // Non-pressable text / list rows showing prices or "post" in prose should not false-trigger.
        assert!(!is_risky_control("¥30 咖啡", "", "list item", false));
        assert!(!is_risky_control("元素列表", "", "button", false));
        assert!(!is_risky_control("Read the blog post", "", "hyperlink", false));
        assert!(!is_risky_control("确定", "", "text", false));
        assert!(!is_risky_control("Search", "searchBox", "edit", false));
    }

    #[test]
    fn chord_allowlist_and_risky_shortcuts() {
        assert!(risky_chord_reason("ctrl+c", true).is_none());
        assert!(risky_chord_reason("ctrl+a", true).is_none());
        assert!(risky_chord_reason("ctrl+v", true).is_none());
        assert!(risky_chord_reason("shift+tab", false).is_none());
        assert!(risky_chord_reason("enter", true).is_none());
        assert!(risky_chord_reason("delete", true).is_none());

        assert!(risky_chord_reason("delete", false).is_some());
        assert!(risky_chord_reason("alt+f4", true).is_some());
        assert!(risky_chord_reason("ctrl+w", true).is_some());
        assert!(risky_chord_reason("ctrl+enter", true).is_some());
        assert!(risky_chord_reason("win+r", true).is_some());
        assert!(risky_chord_reason("ctrl+`", true).is_some());
        assert!(risky_chord_reason("ctrl+shift+k", true).is_some());
        assert!(risky_chord_reason("badmod+a", true).is_some());
    }

    #[test]
    fn sequence_chord_helpers() {
        assert!(is_select_all_chord("Ctrl+A"));
        assert!(is_delete_chord("Backspace"));
        assert!(is_delete_chord("Del"));
        assert!(is_focus_move_chord("Shift+Tab"));
        assert!(is_focus_activate_chord("Return"));
        assert!(is_focus_activate_chord("space"));
    }
}
