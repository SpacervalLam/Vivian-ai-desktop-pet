//! 角色资源注册表 — 多角色架构下，按 char_id 索引 MemoryManager / PsychologyManager / manifest
//!
//! 工具系统（memory_tools）和 manifest 归一化函数按 char_id 索引，
//! 因此同一进程可同时服务多个角色。
//!
//! 每个角色在 state.rs::AppState::initialize 时调用 register_character 注册自己的资源。
//! 工具执行时从 ToolUseContext.char_id 读取当前角色，再通过本注册表获取对应实例。

use std::collections::HashMap;
use std::sync::Arc;

use once_cell::sync::Lazy;
use parking_lot::RwLock;

use crate::engine::manifest::ResourceManifest;
use crate::memory::{MemoryManager, VerifierLlmClient};
use crate::psychology::PsychologyManager;

/// 单个角色的资源集合
pub struct CharacterResources {
    pub memory: MemoryManager,
    pub psychology: Arc<PsychologyManager>,
    pub manifest: Arc<ResourceManifest>,
    pub verifier_llm: Arc<dyn VerifierLlmClient>,
}

// 注意：CharacterResources 字段都不是 Sync（MemoryManager 内部含非 Sync 组件），
// 所以不能直接放进 static。我们用 RwLock<HashMap<String, Arc<...>>> 包一层，
// 但 Arc<CharacterResources> 要求 CharacterResources: Send + Sync。
// 实测 MemoryManager 是 Send + Sync（内部用 Mutex/RwLock 保护），PsychologyManager 同理。
// verifier_llm 是 Arc<dyn VerifierLlmClient>，trait 已要求 Send + Sync。

/// 全局角色资源注册表
static REGISTRY: Lazy<RwLock<HashMap<String, Arc<CharacterResources>>>> =
    Lazy::new(|| RwLock::new(HashMap::new()));

/// 注册一个角色的资源（在 AppState::initialize 中调用）
pub fn register_character(
    char_id: &str,
    memory: MemoryManager,
    psychology: Arc<PsychologyManager>,
    manifest: Arc<ResourceManifest>,
    verifier_llm: Arc<dyn VerifierLlmClient>,
) {
    let res = Arc::new(CharacterResources {
        memory,
        psychology,
        manifest,
        verifier_llm,
    });
    REGISTRY.write().insert(char_id.to_string(), res);
    tracing::info!("[CharacterRegistry] 已注册角色资源: {}", char_id);
}


/// 注销单个角色的资源与 Brain（卸载角色包时释放内存和数据库句柄）。
pub fn unregister_character(char_id: &str) {
    REGISTRY.write().remove(char_id);
    BRAIN_REGISTRY.write().remove(char_id);
    tracing::info!("[CharacterRegistry] 已注销角色资源与 Brain: {}", char_id);
}

/// 只保留当前配置中的角色，避免删角或重初始化失败后旧资源继续常驻。
pub fn retain_characters(active_character_ids: &std::collections::HashSet<String>) {
    REGISTRY
        .write()
        .retain(|char_id, _| active_character_ids.contains(char_id));
    BRAIN_REGISTRY
        .write()
        .retain(|char_id, _| active_character_ids.contains(char_id));
}


/// 获取指定角色的 MemoryManager 克隆
pub fn get_memory_manager(char_id: &str) -> Option<MemoryManager> {
    REGISTRY.read().get(char_id).map(|r| r.memory.clone())
}

/// 获取指定角色的 PsychologyManager
pub fn get_psychology_manager(char_id: &str) -> Option<Arc<PsychologyManager>> {
    REGISTRY.read().get(char_id).map(|r| r.psychology.clone())
}

/// 获取指定角色的 ResourceManifest
pub fn get_manifest(char_id: &str) -> Option<Arc<ResourceManifest>> {
    REGISTRY.read().get(char_id).map(|r| r.manifest.clone())
}


/// 获取已注册的所有角色 ID
pub fn list_character_ids() -> Vec<String> {
    REGISTRY.read().keys().cloned().collect()
}

/// 全局 Brain 注册表（按 char_id 索引）
///
/// Brain 为 Clone（全部字段为 Arc，clone 开销极低），
/// 供工具系统按 char_id 获取 Brain 实例（如 write_diary 工具调用 generate_intelligent_diary）。
static BRAIN_REGISTRY: Lazy<RwLock<HashMap<String, crate::brain::Brain>>> =
    Lazy::new(|| RwLock::new(HashMap::new()));

/// 注册角色 Brain（在 AppState::initialize 中 Brain 构造完成后调用）
pub fn register_brain(char_id: &str, brain: crate::brain::Brain) {
    BRAIN_REGISTRY.write().insert(char_id.to_string(), brain);
    tracing::info!("[CharacterRegistry] 已注册角色 Brain: {}", char_id);
}

/// 获取指定角色的 Brain 克隆
pub fn get_brain(char_id: &str) -> Option<crate::brain::Brain> {
    BRAIN_REGISTRY.read().get(char_id).cloned()
}

/// 已入住角色集合的稳定指纹（排序后拼接）。
///
/// 人设渲染会按“对方是否已入住”裁剪同伴内容，因此缓存键必须包含这个指纹；
/// 否则后导入角色后，旧的 Character 块会一直复用、看不到新角色。
pub fn presence_signature() -> String {
    let mut ids: Vec<String> = BRAIN_REGISTRY.read().keys().cloned().collect();
    ids.sort();
    ids.join(",")
}
