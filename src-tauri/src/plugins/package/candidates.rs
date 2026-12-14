use super::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Candidate {
    pub id: String,
    pub name: String,
    pub version: String,
    pub session_id: String,
    pub created_at: i64,
    pub tested_fingerprint: Option<String>,
    #[serde(default)]
    pub activated: bool,
}

fn root() -> PathBuf {
    crate::utils::path::get_user_data_dir().join("plugin_candidates")
}

fn directory(id: &str) -> Result<PathBuf, String> {
    let uuid = uuid::Uuid::parse_str(id).map_err(|_| "候选 ID 无效")?;
    Ok(root().join(uuid.to_string()))
}

fn save(dir: &Path, candidate: &Candidate) -> Result<(), String> {
    let json = serde_json::to_string(&candidate).map_err(|error| error.to_string())?;
    crate::utils::fs::write_atomic(&dir.join("candidate.json"), &json)
        .map_err(|error| error.to_string())
}

fn read(dir: &Path) -> Result<Candidate, String> {
    let json =
        std::fs::read_to_string(dir.join("candidate.json")).map_err(|error| error.to_string())?;
    let candidate: Candidate = serde_json::from_str(&json).map_err(|error| error.to_string())?;
    if !valid_plugin_dir_name(&candidate.name) || directory(&candidate.id)? != dir {
        return Err("候选元数据无效".into());
    }
    Ok(candidate)
}

pub fn create(draft: &PluginDraft, session_id: &str) -> Result<Candidate, String> {
    let candidate = Candidate {
        id: uuid::Uuid::new_v4().to_string(),
        name: draft.name.clone(),
        version: draft.version.clone(),
        session_id: session_id.into(),
        created_at: chrono::Utc::now().timestamp_millis(),
        tested_fingerprint: None,
        activated: false,
    };
    let dir = directory(&candidate.id)?;
    write_plugin_files(draft, &dir)?;
    save(&dir, &candidate)?;
    Ok(candidate)
}

pub fn list() -> Result<Vec<Candidate>, String> {
    let paths = match std::fs::read_dir(root()) {
        Ok(paths) => paths,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
    };
    let mut candidates: Vec<_> = paths
        .filter_map(Result::ok)
        .filter_map(|entry| read(&entry.path()).ok())
        .collect();
    candidates.sort_by(|left, right| right.created_at.cmp(&left.created_at));
    Ok(candidates)
}

fn verify(staged: &StagedPackage, name: &str) -> Result<serde_json::Value, String> {
    let mut preview = inspect_recommendation_staged(staged)?;
    if preview["key"].as_str() != Some(name) {
        return Err("候选的插件名已变化，请生成新的候选。".into());
    }
    let (_, manifest) = read_manifest(&staged.plugin).map_err(|(_, error)| error)?;
    let mut names = std::collections::HashSet::new();
    let mut scripts = Vec::new();
    for pattern in &manifest.tools {
        for path in glob_json_files(&staged.plugin, pattern) {
            let definition: CustomToolDef =
                serde_json::from_slice(&std::fs::read(path).map_err(|error| error.to_string())?)
                    .map_err(|error| error.to_string())?;
            if !crate::tools::custom_tools::is_valid_tool_name(&definition.name)
                || !names.insert(definition.name.clone())
                || crate::tools::custom_tools::sanitize_parameters(&definition.parameters).is_none()
                || definition.description.trim().is_empty()
                || definition.script.trim().is_empty()
                || crate::tools::custom_tools::forbidden_fragment_in(&definition.script).is_some()
            {
                return Err(format!(
                    "工具 {} 的名称、参数或脚本未通过检查",
                    definition.name
                ));
            }
            scripts.push(definition.script);
        }
    }
    if !scripts.is_empty() {
        for audit in crate::tools::ps_audit::audit_scripts_blocking(&scripts)? {
            if let Some(error) = audit.summary() {
                return Err(error);
            }
        }
    }
    for server in &manifest.mcp_servers {
        server.validate().map_err(|error| error.to_string())?;
    }
    preview["validation"] = serde_json::json!({"manifest":true,"contributions":true,"powershell_scripts_checked":scripts.len(),"executed":false});
    Ok(preview)
}

pub fn test(id: &str) -> Result<serde_json::Value, String> {
    let dir = directory(id)?;
    let mut candidate = read(&dir)?;
    if candidate.activated {
        return Err("该候选已启用".into());
    }
    let staged = stage(&dir.join(&candidate.name))?;
    let preview = verify(&staged, &candidate.name)?;
    candidate.tested_fingerprint = preview["fingerprint"].as_str().map(str::to_owned);
    save(&dir, &candidate)?;
    Ok(preview)
}

pub async fn publish(
    id: &str,
    fingerprint: String,
    skills: &SkillService,
    mcp: &McpManager,
    tools: &ToolSystem,
) -> Result<(), String> {
    let dir = directory(id)?;
    let mut candidate = read(&dir)?;
    if candidate.activated || candidate.tested_fingerprint.as_deref() != Some(fingerprint.as_str())
    {
        return Err("请重新验证并审阅该候选。".into());
    }
    let source = dir.join(&candidate.name);
    install_checked(source, fingerprint, skills, mcp, tools, true).await?;
    candidate.activated = true;
    save(&dir, &candidate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn work_harness_only_publishes_the_validated_candidate() {
        let name = format!("candidate-{}", uuid::Uuid::new_v4().simple());
        let draft = PluginDraft {
            name: name.clone(),
            version: "1.0.0".into(),
            description: "fixture".into(),
            skills: vec![(
                "example.md".into(),
                "---\nname: example\ndescription: Example\n---\nDraft A".into(),
            )],
            tools: vec![],
            mcp_servers: vec![],
            providers: vec![],
            embeddings: vec![],
        };
        let candidate = create(&draft, "fixture-session").unwrap();
        let dir = directory(&candidate.id).unwrap();
        assert!(!plugins_dir().join(&name).exists());
        assert!(candidate.tested_fingerprint.is_none());
        let first = test(&candidate.id).unwrap();
        assert_eq!(first["validation"]["executed"], false);
        assert_eq!(
            read(&dir).unwrap().tested_fingerprint.as_deref(),
            first["fingerprint"].as_str()
        );
        let path = dir.join(&name).join("skills/example.md");
        std::fs::write(
            &path,
            "---\nname: example\ndescription: Example\n---\nDraft B",
        )
        .unwrap();
        let review = inspect(&dir.join(&name)).unwrap();
        assert_ne!(first["fingerprint"], review["fingerprint"]);
        let skills = SkillService::new();
        let tools = std::sync::Arc::new(ToolSystem::new());
        let mcp = McpManager::new(tools.clone()).unwrap();
        let stale = publish(
            &candidate.id,
            first["fingerprint"].as_str().unwrap().into(),
            &skills,
            &mcp,
            &tools,
        )
        .await;
        assert!(stale.is_err());
        assert!(!plugins_dir().join(&name).exists());
        let second = test(&candidate.id).unwrap();
        assert_eq!(second["fingerprint"], review["fingerprint"]);
        publish(
            &candidate.id,
            second["fingerprint"].as_str().unwrap().into(),
            &skills,
            &mcp,
            &tools,
        )
        .await
        .unwrap();
        assert!(plugins_dir().join(&name).is_dir());
        assert!(read(&dir).unwrap().activated);
        assert!(is_plugin_name_trusted(&name));
        delete_plugin(&skills, &mcp, &tools, &name).await.unwrap();
    }
}
