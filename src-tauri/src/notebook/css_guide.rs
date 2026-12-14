//! 自定义 CSS 能力的契约说明（供工具描述与前端提示复用）。
//!
//! 单独成文件的原因：这份「范式」要出现在三个地方——工具 schema 的字段描述、
//! 工具描述正文、前端编辑器的输入提示。写成常量字符串避免三处各写一遍而漂移。


/// 完整范式：变量优先、选择器兜底，并给出反例。
pub const CSS_GUIDE: &str = "\
custom_css 与 palette 互斥：填了custom_css 就以它为唯一主题来源，palette 被忽略。
写法建议：先改CSS 变量做整体换色，再用选择器调排版细节——变量改动面小、不易写错。

示例（换一套深色学术风配色 + 加大标题留白）：
:root { --accent: #4A7C9B; --ink: #1C2024; --rule: #CFD8DC; --accent-grad: linear-gradient(135deg,#31576B,#5E8FA3); }
body { background: #FAFBFC; }
.heading { margin-top: 40px; letter-spacing: 0.5px; }
.card { border-radius: 6px; border-color: #E3E8EB; }

注意：
- 不要写 <style> 标签，直接给纯 CSS 片段（渲染器会自己包进 <style>）
- 正文默认用清晰的系统无衬线字体，封面用衬线字体；优先调整 --font-display，保持正文可读
- .container 的 max-width 决定整页宽度（600/780/820/880px 随布局而定），改它会影响所有块的排版
- 需要完全自由排版（Grid、复杂布局、多页）时改用 create_html_note 自己写整份HTML";
