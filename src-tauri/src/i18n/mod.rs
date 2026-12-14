//! 后端全局语言状态（界面翻译由前端 `src/i18n` 负责）。

use once_cell::sync::Lazy;
use parking_lot::Mutex;

static CURRENT_LANGUAGE: Lazy<Mutex<String>> = Lazy::new(|| Mutex::new("zh-CN".to_string()));

/// 规范化语言代码：zh_CN -> zh-CN
fn normalize_locale(locale: &str) -> String {
    locale.replace('_', "-")
}

/// 初始化当前语言代码
pub fn init_i18n(language: &str) {
    *CURRENT_LANGUAGE.lock() = normalize_locale(language);
}

/// 设置当前语言代码
pub fn set_language(language: &str) {
    init_i18n(language);
}

/// 获取当前语言代码
pub fn get_language() -> String {
    CURRENT_LANGUAGE.lock().clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_locale_normalization_and_switch() {
        set_language("zh_CN");
        assert_eq!(get_language(), "zh-CN");
        set_language("en");
        assert_eq!(get_language(), "en");
        set_language("ja");
        assert_eq!(get_language(), "ja");
        set_language("zh-CN");
    }
}
