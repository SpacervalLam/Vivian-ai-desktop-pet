//! Contracts for the settings-driven provider preset verification queue.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

pub const MODE: &str = "provider_presets";
pub const TOOLS: &[&str] = &[
    "use_skill",
    "list_provider_presets",
    "manage_provider_preset",
    "web_search",
    "read_content",
    "read_spilled_result",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateTarget {
    pub id: String,
    pub label: String,
    pub label_key: Option<String>,
    pub model_count: usize,
    pub verified_at: Option<String>,
    pub verified_source: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemStatus {
    Queued,
    Running,
    Updated,
    Verified,
    Failed,
    Stopped,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateItem {
    pub id: String,
    pub label: String,
    pub status: ItemStatus,
    pub message: Option<String>,
    pub session_id: Option<String>,
    pub source: Option<String>,
    pub added: usize,
    pub removed: usize,
    pub model_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateJob {
    pub id: String,
    #[serde(default)]
    pub revision: u64,
    pub running: bool,
    pub stop_requested: bool,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub items: Vec<UpdateItem>,
}

impl UpdateJob {
    /// A process restart cannot resume an in-flight model request implicitly.
    pub fn recover(&mut self) {
        if !self.running {
            return;
        }
        self.running = false;
        self.revision += 1;
        self.stop_requested = true;
        for item in &mut self.items {
            if matches!(item.status, ItemStatus::Queued | ItemStatus::Running) {
                item.status = ItemStatus::Stopped;
                item.message = Some("应用已重启，请重新发起核对".into());
            }
        }
    }
}

pub fn select_targets(all: &[UpdateTarget], ids: &[String]) -> Result<Vec<UpdateTarget>, String> {
    if ids.is_empty() {
        return Err("请选择至少一个厂商".into());
    }
    let mut seen = BTreeSet::new();
    ids.iter()
        .filter(|id| seen.insert(id.as_str()))
        .map(|id| {
            all.iter()
                .find(|target| target.id == *id)
                .cloned()
                .ok_or_else(|| format!("未找到厂商预设：{id}"))
        })
        .collect()
}

pub fn check_write(target: &str, action: &str, kind: &str, id: &str) -> Result<(), String> {
    if action != "upsert" || kind != "llm" || id != target {
        return Err(format!(
            "本次核对只允许更新 LLM 预设 {target}，不能删除预设或修改其他厂商"
        ));
    }
    Ok(())
}

/// Official domain families for shipped vendors. Other vendors are restricted
/// to the exact public hosts already present in their trusted preset metadata.
pub fn official_roots(id: &str) -> &'static [&'static str] {
    match id {
        "openai" => &["openai.com"],
        "anthropic" => &["anthropic.com", "claude.com"],
        "gemini" => &["google.dev", "google.com"],
        "deepseek" => &["deepseek.com"],
        "qwen" => &["aliyun.com"],
        "glm" => &["bigmodel.cn"],
        "moonshot" => &["moonshot.cn", "moonshot.ai", "kimi.ai"],
        "doubao" => &["volcengine.com"],
        "minimax" => &["minimaxi.com", "minimax.io"],
        "mimo" => &["xiaomimimo.com"],
        "grok" => &["x.ai"],
        "openrouter" => &["openrouter.ai"],
        "groq" => &["groq.com"],
        "ollama" => &["ollama.com"],
        "mistral" => &["mistral.ai"],
        "together" => &["together.ai"],
        "wenxin" => &["baidu.com", "baidubce.com"],
        "hunyuan" => &["tencent.com", "tencentcloudapi.com"],
        _ => &[],
    }
}

pub fn host_matches(host: &str, roots: &[String]) -> bool {
    let host = host.to_ascii_lowercase();
    roots.iter().any(|root| {
        let root = root.trim().to_ascii_lowercase();
        !root.is_empty() && (host == root || host.ends_with(&format!(".{root}")))
    })
}

/// Omitted optional fields keep their current values. Verification cannot rename
/// a vendor or replace presentation/credential requirements as a side effect.
pub fn merge_candidate(current: &Value, input: &Value) -> Result<Value, String> {
    let mut merged = current.clone();
    let target = merged.as_object_mut().ok_or("预设必须为对象")?;
    let input = input.as_object().ok_or("预设参数必须为对象")?;
    for key in [
        "providerType",
        "endpoint",
        "defaultModel",
        "mainModels",
        "contextWindow",
        "suggestedMaxTokens",
        "adapters",
        "reasoningProfiles",
        "protocols",
        "verifiedSource",
    ] {
        if let Some(value) = input.get(key) {
            target.insert(key.into(), value.clone());
        }
    }
    let models = merged["mainModels"]
        .as_array()
        .ok_or("mainModels 必须为模型 ID 数组")?;
    if models.is_empty()
        || models
            .iter()
            .any(|model| model.as_str().is_none_or(|id| id.trim().is_empty()))
    {
        return Err("核对结果必须保留至少一个已核实的模型 ID".into());
    }
    let default = merged["defaultModel"].as_str().unwrap_or("");
    if !models.iter().any(|model| model.as_str() == Some(default)) {
        return Err("默认模型必须属于已核实的模型列表".into());
    }
    Ok(merged)
}

/// Identifier and digest evidence must match the entire token. In particular,
/// "quick" does not prove QUIC, nor does a prefix of a longer digest.
fn require_token(body: &str, token: &str) -> Result<(), String> {
    let needle = token.to_lowercase();
    let part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
    if !needle.is_empty()
        && body.match_indices(&needle).any(|(at, _)| {
            !body[..at].chars().next_back().is_some_and(part)
                && !body[at + needle.len()..].chars().next().is_some_and(part)
        })
    {
        return Ok(());
    }
    Err(format!("本次读取的官方正文缺少完整协议标识或摘要 {token}"))
}

pub fn check_network_policy(old: &Value, next: &Value) -> Result<(), String> {
    if old["native"]["program"]["transportPlugin"].is_object()
        && !next["native"]["program"]["transportPlugin"].is_object()
    {
        return Err("自动核对不能移除已有的传输会话插件".into());
    }
    let prior = &old["native"]["program"]["network"];
    let new = &next["native"]["program"]["network"];
    let requires = |n: &Value| {
        n["requireProxy"] == true || n["udpTunnel"].as_str().is_some_and(|v| v != "auto")
    };
    if requires(prior) && !requires(new) {
        return Err("自动核对不能移除原有协议的强制代理要求".into());
    }
    for field in [
        "streamProvider",
        "datagramProvider",
        "streamProtocol",
        "datagramProtocol",
        "service",
    ] {
        if !prior["driver"][field].is_null() && new["driver"][field].is_null() {
            return Err(format!("自动核对不能移除网络驱动要求 {field}"));
        }
    }
    Ok(())
}

/// Compare changed API tokens with the bodies of successful official reads.
/// URLs alone are insufficient evidence for a new wire name or version.
pub fn check_native_evidence(old: &Value, next: &Value, docs: &str) -> Result<(), String> {
    let before = &old["native"];
    let after = &next["native"];
    if before.is_object() && !after.is_object() {
        return Err("不能在核对中移除原生协议实现".into());
    }
    let docs = docs.to_lowercase().replace("\\/", "/");
    let require = |token: &str| -> Result<(), String> {
        if token.is_empty() || !docs.contains(&token.to_lowercase()) {
            return Err(format!(
                "本次官方文档正文未找到协议证据 {token}，请读取相关章节或保留原值"
            ));
        }
        Ok(())
    };
    check_network_policy(old, next)?;
    let identifier = |token: &str| require_token(&docs, token);
    if after.is_object() {
        for key in ["path", "streamPath", "revision"] {
            if before[key] != after[key] {
                if let Some(value) = after[key].as_str() {
                    for part in value.split("{model}").filter(|p| !p.is_empty()) {
                        require(part)?
                    }
                }
            }
        }
        if after["program"].is_object() && before["program"] != after["program"] {
            let program = &after["program"];
            if let Some(plugin) = program.get("transportPlugin") {
                identifier(plugin["id"].as_str().unwrap_or_default())?;
            }
            match program["transport"].as_str() {
                Some("quic-datagram") => {
                    identifier("QUIC")?;
                    identifier("DATAGRAM")?;
                }
                Some(kind @ ("websocket" | "tcp" | "quic")) => identifier(kind)?,
                _ => (),
            }
            if let Some(alpn) = program["alpn"].as_str().filter(|s| !s.is_empty()) {
                identifier(alpn)?
            }
            let network = &program["network"];
            let previous = &before["program"]["network"];
            match network["udpTunnel"].as_str() {
                Some("plugin") => {
                    let tunnel = &network["tunnelPlugin"];
                    if tunnel["framing"] == "datagram" {
                        identifier("UDP")?;
                    }
                    identifier(tunnel["id"].as_str().unwrap_or_default())?;
                    if let Some(alpn) = tunnel["alpn"].as_str().filter(|s| !s.is_empty()) {
                        identifier(alpn)?
                    }
                }
                Some(kind @ ("socks5" | "connect-udp")) => identifier(kind)?,
                _ => (),
            }
            for field in [
                "streamProvider",
                "datagramProvider",
                "streamProtocol",
                "datagramProtocol",
            ] {
                let id = &network["driver"][field];
                if *id != previous["driver"][field] && !id.is_null() {
                    if let Some(n) = id.as_u64() {
                        identifier(&n.to_string())?
                    } else {
                        identifier(id.as_str().unwrap_or_default())?
                    }
                }
            }
            let service = &network["driver"]["service"];
            if service.is_object() && service != &previous["driver"]["service"] {
                identifier(service["name"].as_str().unwrap_or(""))?;
                identifier(service["sha256"].as_str().unwrap_or(""))?;
            }
            for (name, module) in program["modules"].as_object().into_iter().flatten() {
                if before["program"]["modules"][name]["sha256"] != module["sha256"] {
                    identifier(module["sha256"].as_str().unwrap_or(""))?;
                }
            }
            for term in after["program"]["evidence"]
                .as_array()
                .ok_or("missing program evidence")?
            {
                require(term.as_str().unwrap_or(""))?;
            }
            for header in after["program"]["headers"]
                .as_object()
                .ok_or("missing header names")?
                .keys()
            {
                require(header)?;
            }
        }
        if before["auth"] != after["auth"] && after["auth"] != "program" {
            require(match after["auth"].as_str() {
                Some("google_key") => "x-goog-api-key",
                Some("api_key") => "x-api-key",
                _ => "bearer",
            })?;
        }
        for key in ["request", "response", "stream", "events"] {
            for rule in after[key].as_array().into_iter().flatten() {
                if !before[key].as_array().is_some_and(|v| v.contains(rule)) {
                    require(rule["wire"].as_str().unwrap_or(""))?
                }
            }
        }
    }
    for key in ["temperaturePath", "maxTokensPath"] {
        if next["sampling"][key] != old["sampling"][key] {
            if let Some(path) = next["sampling"][key].as_str() {
                require(path.rsplit('/').next().unwrap_or(""))?;
            }
        }
    }
    for field in next["fields"].as_array().into_iter().flatten() {
        if !old["fields"].as_array().is_some_and(|v| v.contains(field)) {
            let key = field["path"]
                .as_str()
                .and_then(|p| p.rsplit('/').next())
                .or_else(|| field["key"].as_str())
                .unwrap_or("");
            require(key)?;
        }
    }
    Ok(())
}

pub fn model_delta(before: &Value, after: &Value) -> (usize, usize) {
    let models = |row: &Value| {
        row["mainModels"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect::<BTreeSet<_>>()
    };
    let before = models(before);
    let after = models(after);
    (
        after.difference(&before).count(),
        before.difference(&after).count(),
    )
}

pub fn content_changed(before: &Value, after: &Value) -> bool {
    let clean = |row: &Value| {
        let mut row = row.clone();
        if let Some(object) = row.as_object_mut() {
            object.remove("verifiedAt");
            object.remove("verifiedSource");
        }
        row
    };
    clean(before) != clean(after)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn update_scope_rejects_deletion_embedding_and_other_vendors() {
        assert!(check_write("a", "upsert", "llm", "a").is_ok());
        for (action, kind, id) in [
            ("delete", "llm", "a"),
            ("upsert", "embedding", "a"),
            ("upsert", "llm", "b"),
        ] {
            assert!(check_write("a", action, kind, id).is_err());
        }
    }
    #[test]
    fn provider_preset_session_plugin_requires_evidence_and_cannot_disappear() {
        let mut after = json!({"native":{"auth":"program","program":{"headers":{"x-test":{}},"transport":"tcp",
            "transportPlugin":{"abi":1,"id":"example-transport"},"evidence":["hello"]}}});
        let docs = "TCP x-test hello";
        assert!(check_native_evidence(&Value::Null, &after, docs).is_err());
        check_native_evidence(&Value::Null, &after, &format!("{docs} example-transport")).unwrap();
        let old = after.clone();
        after["native"]["program"]
            .as_object_mut()
            .unwrap()
            .remove("transportPlugin");
        assert!(check_native_evidence(&old, &after, docs).is_err());
    }
    #[test]
    fn provider_preset_program_requires_published_digest_and_transport() {
        let hash = "a".repeat(64);
        let next = serde_json::json!({"native":{"auth":"program","program":{"transport":"websocket","headers":{"x-proof":{}},"modules":{"custom":{"sha256":hash}},"evidence":["binary"]}}});
        let docs = "binary x-proof WebSocket";
        assert!(check_native_evidence(&Value::Null, &next, docs).is_err());
        assert!(
            check_native_evidence(&Value::Null, &next, &format!("binary x-proof {hash}")).is_err()
        );
        check_native_evidence(&Value::Null, &next, &format!("{docs} {hash}")).unwrap();
        let mut stream = next;
        stream["native"]["program"]["transport"] = Value::from("quic");
        stream["native"]["program"]["alpn"] = Value::from("example/1");
        assert!(
            check_native_evidence(&Value::Null, &stream, &format!("{docs} {hash} QUIC")).is_err()
        );
        check_native_evidence(
            &Value::Null,
            &stream,
            &format!("{docs} {hash} QUIC example/1"),
        )
        .unwrap();
    }

    #[test]
    fn provider_preset_custom_tunnel_and_drivers_need_whole_official_identifiers() {
        let hash = "a".repeat(64);
        let mut row = json!({"native":{"auth":"program","program":{"transport":"quic-datagram","alpn":"test/1",
          "headers":{"x-proof":{}},"evidence":["binary"],
          "network":{"udpTunnel":"plugin","tunnelPlugin":{"id":"relay-test","alpn":"tunnel/1"},
              "driver":{"streamProvider":"7a056187-0c3e-4031-bbbd-92e5b753de9d","streamProtocol":253,
                 "service":{"name":"TestDrv","sha256":hash}}}}}});
        let docs=format!("binary x-proof QUIC DATAGRAM test/1 relay-test tunnel/1 7a056187-0c3e-4031-bbbd-92e5b753de9d 253 TestDrv {hash}");
        check_native_evidence(&Value::Null, &row, &docs).unwrap();
        for token in [
            "QUIC",
            "DATAGRAM",
            "test/1",
            "relay-test",
            "tunnel/1",
            "253",
            "TestDrv",
            &hash,
        ] {
            let wrong = docs.replace(token, &format!("{token}b"));
            assert!(
                check_native_evidence(&Value::Null, &row, &wrong).is_err(),
                "{token}"
            );
        }
        let old = row.clone();
        for field in ["streamProtocol", "streamProvider", "service"] {
            let mut changed = row.clone();
            changed["native"]["program"]["network"]["driver"][field] = Value::Null;
            assert!(check_native_evidence(&old, &changed, &docs).is_err());
        }
        row["native"]["program"]["network"]["udpTunnel"] = Value::from("auto");
        assert!(check_native_evidence(&old, &row, &docs).is_err());
    }

    #[test]
    fn official_hosts_require_a_domain_boundary() {
        let roots = vec!["openai.com".into()];
        assert!(host_matches("developers.openai.com", &roots));
        assert!(!host_matches("fakeopenai.com", &roots));
        assert!(!host_matches("openai.com.attacker.test", &roots));
    }
    #[test]
    fn partial_updates_preserve_other_fields_and_require_a_real_default() {
        let current = json!({"id":"a","labelKey":"a.label","defaultModel":"old","mainModels":["old"],"needsSecret":true,"reasoningProfiles":[{"source":"retained"}]});
        let next = merge_candidate(
            &current,
            &json!({"mainModels":["new"],"defaultModel":"new","labelKey":"bad","id":"b"}),
        )
        .unwrap();
        assert_eq!(next["id"], "a");
        assert_eq!(next["labelKey"], "a.label");
        assert_eq!(next["reasoningProfiles"], current["reasoningProfiles"]);
        assert_eq!(model_delta(&current, &next), (1, 1));
        assert!(merge_candidate(&current, &json!({"mainModels":[]})).is_err());
        assert!(merge_candidate(&current, &json!({"defaultModel":"missing"})).is_err());
        let mut verified = current.clone();
        verified["verifiedAt"] = json!("2026-10-27");
        assert!(!content_changed(&current, &verified));
    }
    #[test]
    fn target_selection_deduplicates_and_does_not_expand_unknown_ids() {
        let all = vec![UpdateTarget {
            id: "a".into(),
            label: "A".into(),
            label_key: None,
            model_count: 1,
            verified_at: None,
            verified_source: None,
        }];
        assert_eq!(
            select_targets(&all, &["a".into(), "a".into()])
                .unwrap()
                .len(),
            1
        );
        assert!(select_targets(&all, &[]).is_err());
        assert!(select_targets(&all, &["b".into()]).is_err());
    }
    #[test]
    fn interrupted_job_recovery_retains_finished_results() {
        let mut job = UpdateJob {
            id: "job".into(),
            revision: 1,
            running: true,
            stop_requested: false,
            started_at: "now".into(),
            finished_at: None,
            items: vec![
                UpdateItem {
                    id: "a".into(),
                    label: "A".into(),
                    status: ItemStatus::Updated,
                    message: None,
                    session_id: None,
                    source: None,
                    added: 1,
                    removed: 0,
                    model_count: 2,
                },
                UpdateItem {
                    id: "b".into(),
                    label: "B".into(),
                    status: ItemStatus::Running,
                    message: None,
                    session_id: None,
                    source: None,
                    added: 0,
                    removed: 0,
                    model_count: 1,
                },
            ],
        };
        job.recover();
        assert!(!job.running);
        assert_eq!(job.items[0].status, ItemStatus::Updated);
        assert_eq!(job.items[1].status, ItemStatus::Stopped);
    }
}
