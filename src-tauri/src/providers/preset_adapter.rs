use super::spec::{CompiledSpec, ProtocolSpec};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// 供应商预设的协议变体（对齐前端 `ProviderProtocol`，camelCase 序列化）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderProtocolData {
    /// 后端 provider_type 值（openai / chat_completions / anthropic / …）
    pub provider_type: String,
    /// 协议显示名 i18n key（复用 config.proto_* 键）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label_key: Option<String>,
    /// 直接显示名（第三方插件无 i18n 键时使用，优先于 label_key）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// 该协议的接口端点
    #[serde(default)]
    pub endpoint: String,
}

/// 供应商预设（对齐前端 `ProviderPreset`，camelCase 序列化）
///
/// 由插件 `providers.json` 声明，设置 → LLM 页厂商卡片按 id 与内置兜底合并；
/// id 是稳定标识（provider_cache 凭据快照按 id 索引），已发布的 id 不可变更。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderPresetData {
    /// 稳定标识（如 "deepseek"），前端按此与内置预设合并去重
    pub id: String,
    /// 服务商名 i18n key（复用 config.preset_* 键）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label_key: Option<String>,
    /// 直接显示名（第三方插件无 i18n 键时使用，优先于 label_key）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// 默认协议的 provider_type
    pub provider_type: String,
    /// 默认协议端点（base_url）
    #[serde(default)]
    pub endpoint: String,
    /// 默认模型 ID
    #[serde(default)]
    pub default_model: String,
    /// 模型名输入建议列表（datalist，仍可自由输入）
    #[serde(default)]
    pub main_models: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub adapters: Vec<PresetAdapter>,
    #[serde(default)]
    pub reasoning_profiles: Vec<crate::providers::reasoning_profiles::ReasoningProfile>,
    /// 上下文窗口（tokens），用于自动压缩阈值判定
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
    /// 建议单次输出上限（主配置切换预设时写入 ai.max_tokens）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_max_tokens: Option<u32>,
    /// 是否需要 api_secret（文心等 OAuth/HMAC 鉴权）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs_secret: Option<bool>,
    /// 是否需要 app_id
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs_app_id: Option<bool>,
    /// 供应商 API 控制台（「获取 API Key」跳转页）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub console_url: Option<String>,
    /// 协议变体（≥2 时前端显示协议切换器）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocols: Option<Vec<ProviderProtocolData>>,
    /// 上次逐字段核对官方 API 文档的日期（YYYY-MM-DD）。
    ///
    /// 由核对流程写入（经 `upsert_provider_preset` 时取本地系统时间，
    /// 不信任模型凭记忆给出的日期）；字符串而非强类型日期——解析宽容，
    /// 单行格式异常不应导致整个预设文件被拒绝反序列化。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_at: Option<String>,
    /// 本次核对依据的官方文档入口 URL（下次核对直接回访）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_source: Option<String>,
}

/// A preset may specialize one exact route without claiming a shared provider type.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PresetAdapter {
    pub provider_type: String,
    pub endpoint: String,
    pub source: String,
    #[serde(default)]
    pub fields: Vec<ParameterField>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_completions: Option<ChatMapping>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native: Option<super::native_protocol::NativeProtocol>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampling: Option<super::reasoning_profiles::SamplingProfile>,
    /// Verified native strict json_schema support for this exact (provider_type, endpoint).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured_output: Option<bool>,
}

#[derive(Clone, Copy, Default, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum FieldKind {
    #[default]
    Number,
    Integer,
    Boolean,
    Select,
    Strings,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParameterField {
    pub key: String,
    pub label: String,
    #[serde(default)]
    pub kind: FieldKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
}
impl ParameterField {
    fn validate(&self) -> Result<(), String> {
        let error = || format!("表单参数格式、路径或范围无效 {}", self.key);
        if self.label.trim().is_empty()
            || self.label.len() > 120
            || !super::native_protocol::identifier(&self.key)
        {
            return Err(error());
        }
        if let Some(path) = &self.path {
            if !super::reasoning_profiles::safe_parameter_path(path)
                || !path[1..].split('/').all(|p| {
                    super::native_protocol::identifier(p)
                        && !matches!(
                            p.to_lowercase().as_str(),
                            "systeminstruction"
                                | "system_instruction"
                                | "toolconfig"
                                | "store"
                                | "metadata"
                                | "user"
                                | "safetysettings"
                                | "safety_settings"
                                | "output"
                                | "role"
                                | "content"
                                | "parts"
                                | "text"
                                | "responseformat"
                                | "response_format"
                                | "function"
                                | "functions"
                                | "prompt"
                                | "previous_response_id"
                                | "service_tier"
                                | "include"
                                | "background"
                                | "credentials"
                        )
                })
            {
                return Err(error());
            }
        } else if !matches!(
            self.key.as_str(),
            "top_p" | "presence_penalty" | "frequency_penalty"
        ) || self.kind != FieldKind::Number
        {
            return Err(error());
        }
        match self.kind {
            FieldKind::Number | FieldKind::Integer => {
                let (min, max) = (self.min.ok_or_else(error)?, self.max.ok_or_else(error)?);
                if min >= max
                    || min < -2147483648.
                    || max > 4294967295.
                    || (self.kind == FieldKind::Integer && (min.fract() != 0. || max.fract() != 0.))
                    || (self.key == "top_p" && (min < 0. || max > 1.))
                    || (matches!(self.key.as_str(), "presence_penalty" | "frequency_penalty")
                        && (min < -2. || max > 2.))
                {
                    return Err(error());
                }
            }
            FieldKind::Select
                if self.options.is_empty()
                    || self.options.len() > 32
                    || self.options.iter().any(|s| s.is_empty() || s.len() > 80) =>
            {
                return Err(error())
            }
            _ => {}
        }
        Ok(())
    }
    fn accepts(&self, value: &serde_json::Value) -> bool {
        match self.kind {
            FieldKind::Number | FieldKind::Integer => value.as_f64().is_some_and(|n| {
                self.min.is_some_and(|m| n >= m)
                    && self.max.is_some_and(|m| n <= m)
                    && (self.kind != FieldKind::Integer || n.fract() == 0.)
            }),
            FieldKind::Boolean => value.is_boolean(),
            FieldKind::Select => value
                .as_str()
                .is_some_and(|s| self.options.iter().any(|o| o == s)),
            FieldKind::Strings => value.as_array().is_some_and(|v| {
                !v.is_empty()
                    && v.len() <= 16
                    && v.iter()
                        .all(|s| s.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 256))
            }),
        }
    }
}

/// $provider is settings metadata. Only currently declared, valid values
/// for this route reach the payload. A retired control cannot break a route.
pub fn resolve_overrides(
    saved: Option<&serde_json::Value>,
    adapter: Option<&PresetAdapter>,
    profile: Option<&super::reasoning_profiles::ReasoningProfile>,
) -> Result<Option<serde_json::Value>, String> {
    let Some(mut patch) = saved.cloned() else {
        return Ok(None);
    };
    let form = patch
        .as_object_mut()
        .and_then(|obj| obj.remove("$provider"));
    super::request_body::validate(&patch, profile)?;
    if !super::request_body::is_full(&patch) {
        if let (Some(form), Some(adapter)) = (form, adapter) {
            if form["providerType"] == adapter.provider_type && form["endpoint"] == adapter.endpoint
            {
                for field in &adapter.fields {
                    let Some(path) = &field.path else { continue };
                    let value = &form["values"][&field.key];
                    if field.accepts(value) {
                        super::reasoning_profiles::set_path(&mut patch, path, value.clone());
                    }
                }
            }
        }
    }
    Ok(Some(patch))
}

pub fn adapter_for<'a>(
    rows: &'a [ProviderPresetData],
    kind: &str,
    endpoint: &str,
) -> Option<&'a PresetAdapter> {
    let kind = kind.trim();
    let endpoint = endpoint.trim();
    let lookup = |protocol: &str| {
        rows.iter()
            .find(|p| p.owns_route(protocol, endpoint))?
            .adapters
            .iter()
            .find(|a| a.provider_type == protocol && a.endpoint == endpoint)
    };
    lookup(kind).or_else(|| match kind {
        "openai_responses" | "openai-responses" | "responses_api" | "responses-api" => {
            lookup("openai").filter(|a| {
                a.native
                    .as_ref()
                    .is_some_and(|n| n.codec == super::native_protocol::Codec::Responses)
            })
        }
        _ => None,
    })
}

/// Only relative paths and response selectors can change. Auth, host and
/// the conversation/tool payload remain owned by the trusted template.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChatMapping {
    pub path: String,
    pub content: String,
    pub delta: String,
    pub reasoning: Option<String>,
    pub reasoning_delta: Option<String>,
}

impl ChatMapping {
    fn compile(&self) -> Result<CompiledSpec, String> {
        if self.path.len() > 160
            || !self.path.starts_with('/')
            || self.path[1..].split('/').any(|s| {
                s.is_empty()
                    || !s
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                    || matches!(s, "." | "..")
            })
        {
            return Err("协议路径必须是安全的相对 API 路径".into());
        }
        for path in [
            Some(&self.content),
            Some(&self.delta),
            self.reasoning.as_ref(),
            self.reasoning_delta.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            if path.len() > 256 || !path.starts_with("$.") {
                return Err("响应字段必须是以 $. 开头的路径".into());
            }
        }
        let mut spec: ProtocolSpec =
            serde_json::from_str(include_str!("../plugins/protocols/chat_completions.json"))
                .map_err(|e| e.to_string())?;
        spec.transport.as_mut().ok_or("缺少传输模板")?.path = Some(self.path.clone());
        spec.response.content = Some(self.content.clone());
        spec.response.reasoning = self.reasoning.clone();
        let chunk = &mut spec.streaming.as_mut().ok_or("缺少流式模板")?.chunk;
        chunk.text = Some(self.delta.clone());
        chunk.reasoning = self.reasoning_delta.clone();
        CompiledSpec::compile(spec)
    }
}

impl ProviderPresetData {
    pub fn owns_route(&self, kind: &str, endpoint: &str) -> bool {
        (self.provider_type == kind && self.endpoint == endpoint)
            || self
                .protocols
                .iter()
                .flatten()
                .any(|p| p.provider_type == kind && p.endpoint == endpoint)
    }

    // Upgrade existing verified rows without overwriting their sources, fields or custom endpoints.
    pub fn install_missing_adapters(&mut self, bundled: &Self) {
        for adapter in &bundled.adapters {
            if self.owns_route(&adapter.provider_type, &adapter.endpoint)
                && !self.adapters.iter().any(|a| {
                    a.provider_type == adapter.provider_type && a.endpoint == adapter.endpoint
                })
            {
                self.adapters.push(adapter.clone());
            }
        }
    }

    pub fn preflight_network(&self) -> Result<(),String>{
        for a in &self.adapters{
            if let Some(program)=a.native.as_ref().and_then(|n|n.program.as_ref()){
                program.preflight_network(&a.endpoint)?;
            }
        }
        Ok(())
    }
    pub fn validate_adapters(&self) -> Result<(), String> {
        let mut routes = HashSet::new();
        for a in &self.adapters {
            if a.endpoint.is_empty()
                || !self.owns_route(&a.provider_type, &a.endpoint)
                || !routes.insert((&a.provider_type, &a.endpoint))
                || a.fields.len() > 48
                || !reqwest::Url::parse(&a.source).is_ok_and(|url| {
                    url.scheme() == "https" && url.username().is_empty() && url.password().is_none()
                })
            {
                return Err("适配器须绑定本预设的唯一协议和端点并提供 HTTPS 来源".into());
            }
            let mut keys = HashSet::new();
            let mut paths: Vec<&str> = Vec::new();
            for field in &a.fields {
                field.validate()?;
                if !keys.insert(&field.key) {
                    return Err("表单字段重复".into());
                }
                if let Some(path) = &field.path {
                    if paths.iter().any(|old| {
                        *old == path
                            || old.starts_with(&format!("{path}/"))
                            || path.starts_with(&format!("{old}/"))
                    }) {
                        return Err("表单字段路径冲突".into());
                    }
                    paths.push(path);
                }
            }
            if let Some(sampling) = &a.sampling {
                sampling.validate()?;
                if sampling.temperature_path.is_some()
                    && sampling.temperature_path == sampling.max_tokens_path
                {
                    return Err("温度和输出上限不能使用同一个参数".into());
                }
            }
            if let Some(native) = &a.native {
                if a.chat_completions.is_some() {
                    return Err("不能同时声明原生协议和 Chat 映射".into());
                }
                native.validate()?;
            }
            if let Some(mapping) = &a.chat_completions {
                if a.provider_type != "chat_completions" {
                    return Err("Chat 映射只允许用于 chat_completions".into());
                }
                mapping.compile()?;
            }
        }
        Ok(())
    }

    pub fn implementation(
        &self,
        kind: &str,
        endpoint: &str,
    ) -> Result<Option<CompiledSpec>, String> {
        self.adapters
            .iter()
            .find(|a| a.provider_type == kind && a.endpoint == endpoint)
            .and_then(|a| a.chat_completions.as_ref())
            .map(ChatMapping::compile)
            .transpose()
    }
}

pub fn profile_for(
    rows: &[ProviderPresetData],
    kind: &str,
    endpoint: &str,
    model: &str,
) -> Option<super::reasoning_profiles::ReasoningProfile> {
    let owner = rows
        .iter()
        .find(|row| row.owns_route(kind.trim(), endpoint.trim()));
    rows.iter()
        .filter(|row| owner.is_none_or(|p| p.id == row.id))
        .flat_map(|row| &row.reasoning_profiles)
        .find(|profile| profile.matches(kind, model) && profile.validate().is_ok())
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn provider_preset_update_compiles_before_switching_wire_response() {
        let rows: Vec<ProviderPresetData> =
            serde_json::from_str(include_str!("../../plugins/llm-providers/providers.json"))
                .unwrap();
        for row in &rows {
            row.validate_adapters().unwrap();
        }
        let row = rows.iter().find(|p| p.id == "groq").unwrap();
        let current = serde_json::to_value(row).unwrap();
        let mut adapter = current["adapters"][0].clone();
        adapter["chatCompletions"] = json!({
            "path":"/v2/chat", "content":"$.answer", "delta":"$.delta.text"
        });
        let merged = crate::provider_preset_updates::merge_candidate(
            &current,
            &json!({"adapters":[adapter]}),
        )
        .unwrap();
        assert!(crate::provider_preset_updates::content_changed(
            &current, &merged
        ));
        let updated: ProviderPresetData = serde_json::from_value(merged).unwrap();
        updated.validate_adapters().unwrap();
        assert_eq!(updated.adapters[0].fields[0].key, "top_p");
        let spec = updated
            .implementation(&row.provider_type, &row.endpoint)
            .unwrap()
            .unwrap();
        assert_eq!(
            spec.resp_content
                .unwrap()
                .first_str(&json!({"answer":"ok"}))
                .as_deref(),
            Some("ok")
        );
        assert_eq!(
            spec.chunk
                .text
                .unwrap()
                .first_str(&json!({"delta":{"text":"token"}}))
                .as_deref(),
            Some("token")
        );
        assert!(row
            .implementation(&row.provider_type, &row.endpoint)
            .unwrap()
            .is_none());
    }

    #[test]
    fn provider_preset_scoped_implementation_and_form() {
        let mut row: ProviderPresetData = serde_json::from_value(json!({
            "id":"vendor","providerType":"chat_completions","endpoint":"https://api.example.org",
            "adapters":[{"providerType":"chat_completions","endpoint":"https://api.example.org",
                "source":"https://example.org/docs","fields":[{"key":"top_p","label":"Top P","min":0,"max":1}],
                "chatCompletions":{"path":"/v2/chat","content":"$.result.text","delta":"$.result.delta"}}]
        })).unwrap();
        row.validate_adapters().unwrap();
        let spec = row
            .implementation("chat_completions", &row.endpoint)
            .unwrap()
            .unwrap();
        assert_eq!(
            spec.spec.transport.unwrap().path.as_deref(),
            Some("/v2/chat")
        );
        assert!(row
            .implementation("chat_completions", "https://other.org")
            .unwrap()
            .is_none());
        assert!(row
            .implementation("openai", &row.endpoint)
            .unwrap()
            .is_none());
        row.adapters[0].fields[0].key = "messages".into();
        assert!(row.validate_adapters().is_err());
        row.adapters[0].fields.clear();
        for bad in ["//evil.org", "/../admin", "/v1?key=x", "https://evil.org"] {
            row.adapters[0].chat_completions.as_mut().unwrap().path = bad.into();
            assert!(row.validate_adapters().is_err());
        }
        row.adapters[0].chat_completions.as_mut().unwrap().path = "/v2/chat".into();
        row.adapters[0].chat_completions.as_mut().unwrap().delta = "$.broken[".into();
        assert!(row.validate_adapters().is_err());
    }
}
