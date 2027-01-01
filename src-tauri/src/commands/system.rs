//! 系统命令 - 系统信息、进程管理与应用控制

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
use tauri::{Emitter, Manager, State};

use crate::state::AppState;

/// Keep CPU sampling history and share a one-second snapshot across windows.
/// System::new() deliberately avoids enumerating processes for a CPU/RAM query.
struct SystemInfoSampler {
    system: System,
    cached: Option<(Instant, Value)>,
}

impl SystemInfoSampler {
    fn new() -> Self { Self { system: System::new(), cached: None } }

    fn sample(&mut self) -> Value {
        if let Some((at, value)) = &self.cached {
            if at.elapsed() < Duration::from_secs(1) { return value.clone(); }
        }
        self.system.refresh_cpu_usage();
        self.system.refresh_memory();
        let total = self.system.total_memory();
        let used = self.system.used_memory();
        let value = json!({
            "cpu_usage": self.system.global_cpu_usage(),
            "cpu_count": self.system.cpus().len(),
            "total_memory": total,
            "used_memory": used,
            "available_memory": total.saturating_sub(used),
            "memory_usage_pct": if total > 0 { used as f64 / total as f64 * 100.0 } else { 0.0 },
            "uptime": System::uptime(),
            "host_name": System::host_name().unwrap_or_default(),
            "os_name": System::name().unwrap_or_default(),
            "os_version": System::os_version().unwrap_or_default(),
        });
        self.cached = Some((Instant::now(), value.clone()));
        value
    }
}

static SYSTEM_INFO: Lazy<Mutex<SystemInfoSampler>> = Lazy::new(|| Mutex::new(SystemInfoSampler::new()));

#[cfg(test)]
mod sampler_tests {
    use super::*;

    #[test]
    fn snapshots_never_enumerate_processes_and_refresh_after_expiry() {
        let mut sampler = SystemInfoSampler::new();
        let first = sampler.sample();
        assert_eq!(sampler.sample(), first);
        assert!(sampler.system.processes().is_empty());
        sampler.cached.as_mut().unwrap().0 = Instant::now() - Duration::from_secs(2);
        let next = sampler.sample();
        assert!(next["cpu_usage"].as_f64().unwrap().is_finite());
        assert!(sampler.cached.as_ref().unwrap().0.elapsed() < Duration::from_secs(1));
        assert!(sampler.system.processes().is_empty());
    }

    #[test]
    #[ignore = "controlled local performance measurement"]
    fn system_info_performance_baseline() {
        for _ in 0..3 {
            let started = Instant::now();
            let mut old = System::new_with_specifics(sysinfo::RefreshKind::everything());
            old.refresh_cpu_usage();
            old.refresh_memory();
            let old_us = started.elapsed().as_micros();
            let started = Instant::now();
            let mut sampler = SystemInfoSampler::new();
            let value = sampler.sample();
            let cold_us = started.elapsed().as_micros();
            let started = Instant::now();
            for _ in 0..100 { std::hint::black_box(sampler.sample()); }
            let cached_us = started.elapsed().as_micros() / 100;
            assert!(value["total_memory"].as_u64().unwrap() > 0);
            println!("system_info old_us={old_us} new_cold_us={cold_us} new_cached_us={cached_us} old_processes={} new_processes={}",
                old.processes().len(), sampler.system.processes().len());
        }
    }
}

/// 恢复出厂清扫标记文件（写入用户数据目录根，下次启动时消费并删除）
const FACTORY_RESET_MARKER: &str = ".factory_reset_pending";

/// 只清理明确的记忆路径；未知目录、配置和内容资产默认保留。
const MEMORY_RESET_PATHS: &[&str] = &[
    "memory", "history", "psychology", "mind", "proactive", "user_facts.json",
    "self_state.json", "meme_acquisition_state.json", "presence/state.json",
    "diary/diaries.json", "persona/evolution.json", "persona/dynamic_profile.json",
    "persona/persona_events.jsonl", "companion-v2/memory", "companion-v2/history",
    "companion-v2/mind", "companion-v2/proactive", "companion-v2/psychology.json",
    "companion-v2/user_facts.json", "companion-v2/user_model.json", "user_model.json", "companion-v2/research",
];
const SHARED_MEMORY_RESET_PATHS: &[&str] = &[
    "memory-history", "memory-history-locks",
    "memory", "history", "psychology", "mind", "proactive", "user_facts.json",
    "user_model.json", "companion-v2/user_model.json",
    "common/memory", "common/diary/diaries.json", "diary/diaries.json",
    "companion-v2/memory", "companion-v2/common/memory", "companion-v2/psychology", "shared/memory",
    "persona/evolution.json", "persona/dynamic_profile.json", "persona/persona_events.jsonl",
    "token_usage.json",
];

/// 记忆目录内也保留配置，避免删除混存的设置；不跟随符号链接。
fn remove_memory_path(path: &std::path::Path) -> std::io::Result<()> {
    if path.ancestors().any(|ancestor| std::fs::symlink_metadata(ancestor)
        .is_ok_and(|metadata| metadata.file_type().is_symlink())) {
        return Ok(());
    }
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if metadata.file_type().is_symlink() { return Ok(()); }
    if metadata.is_dir() {
        for entry in std::fs::read_dir(path)? {
            remove_memory_path(&entry?.path())?;
        }
        if std::fs::read_dir(path)?.next().is_none() { std::fs::remove_dir(path)?; }
        return Ok(());
    }
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    if name.contains("config") || name == "trigger_preferences.json" || name.ends_with(".yaml") || name.ends_with(".yml") {
        return Ok(());
    }
    std::fs::remove_file(path)
}

/// 写入恢复出厂清扫标记
///
/// 标记在下次启动、任何数据模块打开文件前被消费：
/// 此时 SQLite 连接等尚未建立，可清理记忆文件而不改动配置。
fn mark_factory_reset_sweep(keep_imported_characters: bool) -> Result<(), String> {
    let marker = crate::utils::path::get_user_data_dir().join(FACTORY_RESET_MARKER);
    std::fs::write(&marker, if keep_imported_characters { "1" } else { "remove-imported-characters" }).map_err(|e| format!("写入恢复出厂清扫标记失败: {e}"))
}

/// 启动时消费清扫标记：只删除明确的记忆内容，保留全部配置和内容资产
///
/// 必须在 AppState::new() 之前调用（任何 MemoryManager / 向量库 /
/// 事件账本初始化之前），否则被占用的文件（如 vectors.db）在 Windows
/// 上因共享冲突无法删除。
pub fn factory_reset_sweep_if_pending() -> Result<(), String> {
    let root = crate::utils::path::get_user_data_dir();
    sweep_factory_reset_dir(&root)
}

fn sweep_factory_reset_dir(root: &std::path::Path) -> Result<(), String> {
    let marker = root.join(FACTORY_RESET_MARKER);
    if !marker.exists() {
        return Ok(());
    }
    tracing::info!("[factory_reset] 检测到清扫标记，开始重置用户本地数据目录: {}", root.display());

    let mut targets: Vec<std::path::PathBuf> = SHARED_MEMORY_RESET_PATHS.iter()
        .map(|name| root.join(name)).collect();
    let characters = root.join("characters");
    if characters.is_dir() {
        for entry in std::fs::read_dir(&characters).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            if entry.file_type().map_err(|e| e.to_string())?.is_dir() {
                targets.extend(MEMORY_RESET_PATHS.iter().map(|name| entry.path().join(name)));
            }
        }
    }
    let mut removed = 0usize;
    let mut failed = 0usize;
    for path in targets {
        let name = path.strip_prefix(root).unwrap_or(&path).display().to_string();
        // Windows 重启时旧进程可能尚未释放 SQLite 等文件句柄。
        // 短暂重试；仍失败则保留标记，不允许启动后读取旧数据。
        let mut result = Ok(());
        for attempt in 0..20 {
            result = remove_memory_path(&path);
            if result.is_ok() || result.as_ref().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
                result = Ok(());
                break;
            }
            if attempt < 19 {
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
        }
        match result {
            Ok(()) => {
                removed += 1;
                tracing::info!("[factory_reset] 已删除: {}", name);
            }
            Err(e) => {
                failed += 1;
                tracing::warn!("[factory_reset] 删除 {} 失败: {e}", name);
            }
        }
    }

    tracing::info!(
        "[factory_reset] 用户数据目录清扫完成：删除 {} 项，失败 {} 项",
        removed,
        failed
    );
    if failed > 0 {
        return Err(format!("恢复出厂清扫未完成（{failed} 项失败）。清扫标记已保留；请关闭占用数据目录的程序后重新启动。"));
    }
    let selection = std::fs::read_to_string(&marker).map_err(|e| e.to_string())?;
    if selection == "remove-imported-characters" {
        // Run before any package snapshot or character state is initialized.
        // Every character, starters included, is installed as a package, so no
        // character keeps its local data across a reset that removes characters.
        remove_reset_character_path(&root.join("character-packages")).map_err(|e| e.to_string())?;
        if characters.is_dir() {
            for entry in std::fs::read_dir(&characters).map_err(|e| e.to_string())? {
                remove_reset_character_path(&entry.map_err(|e| e.to_string())?.path()).map_err(|e| e.to_string())?;
            }
        }
    }
    std::fs::remove_file(&marker).map_err(|e| format!("删除恢复出厂清扫标记失败: {e}"))
}

fn remove_reset_character_path(path: &std::path::Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(metadata) if metadata.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
    }
}

#[cfg(test)]
mod reset_tests {
    use super::*;

    #[test]
    fn mixed_memory_directory_preserves_configuration_and_clears_shared_memory() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for name in ["characters/nana/companion-v2/proactive/state.json",
            "characters/nana/companion-v2/proactive/config.json",
            "characters/nana/companion-v2/proactive/trigger_preferences.json",
            "companion-v2/memory/events.db", "unknown/settings.json"] {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "original").unwrap();
        }
        std::fs::write(root.join(FACTORY_RESET_MARKER), "1").unwrap();
        sweep_factory_reset_dir(root).unwrap();
        assert!(!root.join("characters/nana/companion-v2/proactive/state.json").exists());
        assert!(!root.join("companion-v2/memory/events.db").exists());
        for name in ["characters/nana/companion-v2/proactive/config.json",
            "characters/nana/companion-v2/proactive/trigger_preferences.json", "unknown/settings.json"] {
            assert_eq!(std::fs::read_to_string(root.join(name)).unwrap(), "original");
        }
    }

    #[test]
    fn sweep_only_runs_with_marker_and_preserves_settings() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("characters/nana/memory")).unwrap();
        std::fs::write(root.join("characters/nana/memory/dialogue.json"), "old dialogue").unwrap();
        std::fs::write(root.join("config.yaml"), "settings").unwrap();
        for name in ["characters/nana/sound/config.json", "characters/nana/sound/voice.yaml",
            "characters/nana/persona/persona.json", "characters/nana/diary/config.json",
            "plugins/plugin.json", "mcp/config.json", "todo/tasks.json", "notebook/note.json"] {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "preserve exactly").unwrap();
        }
        std::fs::write(root.join("token_usage.json"), "42").unwrap();
        for name in ["characters/nana/companion-v2/user_model.json", "characters/vivian/user_model.json", "companion-v2/user_model.json"] {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "old user knowledge").unwrap();
        }
        let git_objects = root.join("memory-history/characters/nana/repository.git/objects");
        std::fs::create_dir_all(&git_objects).unwrap();
        std::fs::write(git_objects.join("old-note"), "private history").unwrap();

        sweep_factory_reset_dir(root).unwrap();
        assert!(root.join("characters").exists());
        std::fs::write(root.join(FACTORY_RESET_MARKER), "1").unwrap();
        sweep_factory_reset_dir(root).unwrap();
        assert!(!root.join("characters/nana/memory").exists());
        assert!(!root.join("memory-history").exists());
        assert!(!root.join(FACTORY_RESET_MARKER).exists());
        for name in ["characters/nana/companion-v2/user_model.json", "characters/vivian/user_model.json", "companion-v2/user_model.json"] {
            assert!(!root.join(name).exists());
        }
        assert_eq!(std::fs::read_to_string(root.join("config.yaml")).unwrap(), "settings");
        for name in ["characters/nana/sound/config.json", "characters/nana/sound/voice.yaml",
            "characters/nana/persona/persona.json", "characters/nana/diary/config.json",
            "plugins/plugin.json", "mcp/config.json", "todo/tasks.json", "notebook/note.json"] {
            assert_eq!(std::fs::read_to_string(root.join(name)).unwrap(), "preserve exactly");
        }
        assert!(!root.join("token_usage.json").exists());

    }

    #[cfg(windows)]
    #[test]
    fn sweep_retries_until_old_process_releases_file() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("characters/nana/memory")).unwrap();
        let file = std::fs::OpenOptions::new().write(true).create(true).share_mode(0)
            .open(root.join("characters/nana/memory/locked.db")).unwrap();
        std::fs::write(root.join(FACTORY_RESET_MARKER), "1").unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(500));
            drop(file);
        });
        sweep_factory_reset_dir(root).unwrap();
        release.join().unwrap();
        assert!(!root.join("characters/nana/memory").exists());
        assert!(!root.join(FACTORY_RESET_MARKER).exists());
    }

    #[cfg(windows)]
    #[test]
    fn locked_data_keeps_marker_until_next_successful_sweep() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("characters/nana/memory")).unwrap();
        let file = std::fs::OpenOptions::new().write(true).create(true).share_mode(0)
            .open(root.join("characters/nana/memory/locked.db")).unwrap();
        std::fs::write(root.join(FACTORY_RESET_MARKER), "1").unwrap();
        assert!(sweep_factory_reset_dir(root).is_err());
        assert!(root.join(FACTORY_RESET_MARKER).exists());
        drop(file);
        sweep_factory_reset_dir(root).unwrap();
        assert!(!root.join("characters/nana/memory").exists());
        assert!(!root.join(FACTORY_RESET_MARKER).exists());
    }
}

/// 查询 Brain 是否已初始化完成（前端据此决定是否调用依赖 Brain 的命令）
#[tauri::command]
pub fn is_initialized(state: State<'_, Arc<AppState>>) -> bool {
    state.is_initialized()
}

/// 查询启动进度快照（供启动 Toast 窗口挂载时补齐监听注册前错过的进度）
#[tauri::command]
pub fn get_startup_progress() -> Value {
    let (in_progress, state) = crate::startup::progress_snapshot();
    json!({
        "in_progress": in_progress,
        "current": state.as_ref().map(|s| s.current),
        "total": state.as_ref().map(|s| s.total),
        "stage": state.as_ref().map(|s| s.stage.clone()),
    })
}

/// 退出整个应用（通过 Tauri 正常退出流程，确保窗口销毁与资源清理）
#[tauri::command]
pub fn exit_app(app: tauri::AppHandle) {
    tracing::info!("[exit_app] 收到退出请求，触发 Tauri 正常退出流程");
    crate::recovery::stop();
    // 先置退出标志，光标追踪线程在下一轮循环（≤60ms）内退出
    crate::commands::window::APP_EXITING.store(true, Ordering::SeqCst);
    if let Err(error) = super::system_tray::destroy_tray(app.clone()) {
        tracing::warn!("[exit_app] 隐藏托盘失败: {error}");
    }
    app.exit(0);
}

/// 恢复出厂设置完成后展示的独立置顶提示窗口。
pub const RESTART_PROMPT_LABEL: &str = "restart_prompt";

/// 提示窗口是否正在展示。为 true 时设置窗口与提示窗口自身的 CloseRequested 都会被拦截，
/// 用户必须选择「立即重启」或「退出应用」。
static RESTART_PROMPT_ACTIVE: AtomicBool = AtomicBool::new(false);

pub fn restart_prompt_active() -> bool {
    RESTART_PROMPT_ACTIVE.load(Ordering::SeqCst)
}

/// 供前端关闭拦截逻辑查询提示窗口状态（App.tsx / ConfigWindow 的 onCloseRequested）。
#[tauri::command]
pub fn is_restart_prompt_active() -> bool {
    restart_prompt_active()
}

/// 创建或唤起重启提示窗口（必须在主线程调用）。
fn reveal_restart_prompt_window(app: &tauri::AppHandle) -> Result<(), String> {
    use tauri::{WebviewUrl, WebviewWindowBuilder};

    if let Some(window) = app.get_webview_window(RESTART_PROMPT_LABEL) {
        let _ = window.show();
        let _ = window.set_focus();
        return Ok(());
    }

    let window = WebviewWindowBuilder::new(
        app,
        RESTART_PROMPT_LABEL,
        WebviewUrl::App("index.html?view=restart_prompt".into()),
    )
    .title("Vivian")
    .inner_size(460.0, 320.0)
    .resizable(false)
    .closable(false)
    .minimizable(false)
    .maximizable(false)
    .decorations(false)
    .transparent(true)
    .shadow(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .center()
    .focused(true)
    .visible(false)
    .build()
    .map_err(|e| format!("创建重启提示窗口失败: {e}"))?;

    crate::borderless::guard(&window);
    // WebView 首帧可能因初始化较慢而迟到；到点仍未显形就主动兜底显示，
    // 避免窗口隐藏时设置窗口处于不可关闭、也无提示可点的状态。
    let fallback = window.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let _ = fallback.show();
        let _ = fallback.set_focus();
    });
    Ok(())
}

/// 恢复出厂设置：原子化执行「锁死行为 → 停止后台任务 → 清空数据」
///
/// 整个流程在后端单命令内完成，避免前端分步调用产生的时间窗口竞态：
///
/// 1. 设置 `factory_reset_in_progress = true`，所有前端定时器驱动的 tick 命令
///    （proactive_tick / psychology_micro_tick / mood_expression_tick / auto_expression_tick）
///    立即返回跳过，不再产生新行为。
/// 2. 停止所有可停止的后台子系统：proactive / scheduler / speech / activity_journal /
///    PetController（动作 + 状态机）。
/// 3. 等待 grace period（500ms），让已 spawn 的 LLM/记忆任务跑完或检测到标志。
/// 4. 执行数据清空：每个角色 clear_all_memories + 全局 clear_common_memories。
/// 5. 写入清扫标记后返回，由前端弹窗让用户选择立即重启（restart_app）或退出（exit_app），
///    重启后在数据模块打开前清理明确的记忆路径。
///    保留声音配置、插件/MCP、待办与笔记；角色数据是否保留由标记决定，用量统计一并重置。
#[tauri::command]
pub async fn factory_reset(
    keep_imported_characters: Option<bool>,
    app: tauri::AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    tracing::info!("[factory_reset] 开始恢复出厂设置流程");
    // 在任何清空操作之前保证标记落盘，写入失败时不破坏当前数据。
    mark_factory_reset_sweep(keep_imported_characters.unwrap_or(true))?;

    // ===== 1. 锁死所有行为 =====
    state.set_factory_reset_in_progress(true);
    tracing::info!("[factory_reset] 已设置 factory_reset_in_progress 标志，所有 tick 命令将被拒绝");

    // ===== 2. 停止所有后台子系统 =====
    // 2.1 停止所有角色的主动对话 + 活动日志 + PetController
    {
        let chars = state.characters.read();
        for (id, instance) in chars.iter() {
            instance.brain.stop_proactive();
            instance.brain.proactive.activity_journal().stop();
            let _ = instance.pet_controller.stop_all_motions();
            instance.pet_controller.stop();
            tracing::info!("[factory_reset] 已停止角色 {} 的 proactive / activity_journal / pet_controller", id);
        }
    }

    // 2.2 只停止调度器，保留用户的待办和定时任务。
    state.scheduler.shutdown();
    tracing::info!("[factory_reset] 已停止 Scheduler");

    // 2.3 停止全局 SpeechPlanner（TTS 队列）
    {
        let planner = crate::speech::planner::planner().await;
        if let Err(e) = planner.stop_all().await {
            tracing::warn!("[factory_reset] 停止 SpeechPlanner 失败: {e}");
        } else {
            tracing::info!("[factory_reset] 已停止 SpeechPlanner");
        }
    }

    // ===== 3. grace period：让已 spawn 的短期任务完成 =====
    // 这些任务（inner_monologue / memory_consolidation / 夜间巩固 / 日常巩固）
    // 句柄未保存无法 abort，但 tick 命令已被拒绝，新任务不会再产生。
    // 等待 500ms 让进行中的 LLM 调用或写入完成，避免与清空操作竞态。
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // ===== 4. 执行数据清空 =====
    // 复用 clear_all_memories 的内部逻辑（不通过 Tauri 命令层），保持单一权威实现。
    tracing::info!("[factory_reset] 开始清空所有角色数据");
    let char_ids: Vec<String> = state.characters.read().keys().cloned().collect();
    for char_id in &char_ids {
        match crate::commands::memory::clear_all_memories(
            app.clone(),
            state.clone(),
            Some(char_id.clone()),
        )
        .await
        {
            Ok(()) => tracing::info!("[factory_reset] 角色 {} 数据已清空", char_id),
            Err(e) => tracing::warn!("[factory_reset] 角色 {} 数据清空失败: {e}", char_id),
        }
    }
    // 清空共同记忆（无角色归属的全局共享记忆）
    if let Err(e) = crate::commands::memory::clear_common_memories(app.clone()).await {
        tracing::warn!("[factory_reset] 清空共同记忆失败: {e}");
    } else {
        tracing::info!("[factory_reset] 共同记忆已清空");
    }

    // 清空应用解析缓存（避免历史错误映射残留影响后续 open_application 调用）
    // 应用解析配置与缓存不属于记忆，保留。

    // ===== 5. 重置用量统计 =====
    // 内存缓存立即清零（避免退出时的 flush 把旧数据写回磁盘），
    // 磁盘文件由重启后的清扫阶段删除。
    crate::providers::usage_store::clear();
    crate::commands::chat::clear_spoken_turn_state();
    tracing::info!("[factory_reset] 用量统计已重置");

    // ===== 6. 完成清扫标记写入，展示独立置顶提示窗口 =====
    tracing::info!("[factory_reset] 数据清空完成，展示重启提示窗口");
    // 清扫标记已落盘，重启后会在 AppState 构造前只清理明确的记忆路径，
    // 保留配置与内容资产，覆盖内存清空未触达的文件
    // （screenshots / images / discovery / 历史遗留目录等）。
    // 这里不再自动重启：由独立的置顶窗口让用户选择「立即重启」或「退出应用」，
    // 分别调用 restart_app / exit_app 完成收尾。
    //
    // 先置位再创建：即使创建过程中用户按下 Alt+F4，设置窗口的关闭请求也会被拦截。
    RESTART_PROMPT_ACTIVE.store(true, Ordering::SeqCst);
    let prompt_app = app.clone();
    if let Err(error) = app.run_on_main_thread(move || {
        if let Err(error) = reveal_restart_prompt_window(&prompt_app) {
            tracing::error!("[factory_reset] {error}");
            RESTART_PROMPT_ACTIVE.store(false, Ordering::SeqCst);
        }
    }) {
        tracing::error!("[factory_reset] 无法调度重启提示窗口创建: {error}");
        RESTART_PROMPT_ACTIVE.store(false, Ordering::SeqCst);
    }
    Ok(())
}

/// 恢复出厂设置后由前端弹窗触发：立即重启应用
#[tauri::command]
pub fn restart_app(app: tauri::AppHandle) {
    tracing::info!("[restart_app] 收到重启请求，开始重启应用");
    crate::recovery::restart(&app);
}

/// 重新初始化 Brain / ModelRouter / MemoryManager
///
/// 用户在设置面板修改 LLM 配置（API Key / Endpoint / Model / 路由矩阵）后调用，
/// 让新配置立即生效，无需重启应用。失败时返回错误，前端可提示用户。
#[tauri::command]
pub async fn reinitialize(
    state: State<'_, Arc<AppState>>,
    app: tauri::AppHandle,
) -> Result<(), String> {
    use tauri::Emitter;
    let _reinitialize_guard = state.reinitialize_lock.lock().await;
    tracing::info!("[reinitialize] 开始重新初始化 Brain / ModelRouter");
    crate::startup::begin_startup();
    // 复用启动进度 Toast 窗口展示重初始化进度（进度经快照 + 周期重发补齐）
    crate::startup::show_startup_toast();

    // 与启动流程一致：重新初始化前先确保主 LLM / 嵌入服务配置完成，
    // 本地 Ollama 场景下先启动服务并等待模型可用。
    if !crate::startup::preflight(&app, state.inner()).await {
        crate::startup::finish_startup();
        return Err(crate::startup::progress_snapshot().1
            .map(|progress| progress.stage)
            .unwrap_or_else(|| "启动预检未通过，请检查主 LLM 与嵌入服务配置".to_string()));
    }

    if let Err(e) = state.initialize().await {
        tracing::error!("[reinitialize] 重新初始化失败: {e}");
        crate::startup::emit_progress(100, 100, "初始化失败，请检查配置");
        crate::startup::finish_startup();
        crate::startup::open_config_with_guide(&app);
        return Err(e.to_string());
    }
    crate::startup::emit_progress(100, 100, "启动完成 ✓");
    crate::startup::finish_startup();
    // 首次启动若因配置未完成跳过了角色窗口创建，配置保存并重试初始化后补建窗口
    crate::create_character_windows(&app, state.inner());
    // 重新注入 AppHandle（新 router 实例不携带旧 handle）
    if let Some(router) = state.model_router.read().as_ref() {
        router.set_app_handle(app.clone());
    }
    // ToolSystem survives reinitialization, so refresh all runtime settings.
    let tools = state.config.read().get_all().tools;
    state.tool_system.apply_config(&tools);
    let _ = app.emit("app:ready", ());
    tracing::info!("[reinitialize] 重新初始化完成");
    Ok(())
}

/// 获取系统信息（CPU、内存）
#[tauri::command]
pub fn get_system_info() -> Result<Value, String> {
    Ok(SYSTEM_INFO.lock().sample())
}

/// 跨应用的键鼠空闲秒数；不支持或读取失败时返回空值。
#[tauri::command]
pub fn get_system_input_idle_seconds() -> Option<f64> {
    crate::utils::get_system_idle_seconds()
}

/// 当前系统主输出音量与静音快照（Core Audio）。
#[tauri::command]
pub fn get_system_volume() -> crate::world::VolumeSnapshot {
    crate::world::get_volume()
}

/// 设置系统主输出音量（0..=100）并广播 `system:volume-changed`。
#[tauri::command]
pub fn set_system_volume(
    app: tauri::AppHandle,
    level: u8,
) -> Result<crate::world::VolumeSnapshot, String> {
    let snapshot = crate::world::set_volume(level)?;
    let _ = app.emit("system:volume-changed", &snapshot);
    Ok(snapshot)
}

/// 设置系统主输出静音状态并广播 `system:volume-changed`。
#[tauri::command]
pub fn set_system_mute(
    app: tauri::AppHandle,
    muted: bool,
) -> Result<crate::world::VolumeSnapshot, String> {
    let snapshot = crate::world::set_mute(muted)?;
    let _ = app.emit("system:volume-changed", &snapshot);
    Ok(snapshot)
}

/// 当前系统主输出是否静音（Core Audio）。
#[tauri::command]
pub fn get_system_mute() -> bool {
    crate::world::get_volume().muted
}

#[derive(serde::Serialize)]
pub struct GalleryImage {
    pub name: String,
    pub path: String,
    pub modified: u64,
}

/// 列出用户数据目录 `images/` 下的聊天图片（新→旧）。
#[tauri::command]
pub fn list_gallery_images() -> Result<Vec<GalleryImage>, String> {
    let dir = crate::utils::path::get_user_data_dir().join("images");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Ok(Vec::new());
    };
    let mut images: Vec<GalleryImage> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if !path.is_file() {
                return None;
            }
            let extension = path.extension()?.to_str()?.to_ascii_lowercase();
            if !matches!(extension.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp") {
                return None;
            }
            let name = path.file_name()?.to_string_lossy().into_owned();
            let modified = entry
                .metadata()
                .ok()?
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_secs();
            Some(GalleryImage { name, path: path.to_string_lossy().into_owned(), modified })
        })
        .collect();
    images.sort_by(|a, b| b.modified.cmp(&a.modified));
    Ok(images)
}

/// Import copies so albums remain available after the source folder is moved.
#[tauri::command]
pub async fn import_gallery_images(paths: Vec<String>) -> Result<Vec<String>, String> {
    tokio::task::spawn_blocking(move || {
        let destination = crate::utils::path::get_user_data_dir().join("images");
        std::fs::create_dir_all(&destination).map_err(|e| e.to_string())?;
        let destination = destination.canonicalize().map_err(|e| e.to_string())?;
        let mut pending: Vec<std::path::PathBuf> = paths.into_iter().map(Into::into).collect();
        let mut imported = Vec::new();
        while let Some(path) = pending.pop() {
            let metadata = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if metadata.file_type().is_symlink() { continue; }
            if metadata.is_dir() {
                if path.canonicalize().map_err(|e| e.to_string())? == destination { continue; }
                for entry in std::fs::read_dir(&path).map_err(|e| e.to_string())? {
                    pending.push(entry.map_err(|e| e.to_string())?.path());
                }
            } else if metadata.is_file() {
                let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
                if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp") { continue; }
                use std::io::Read;
                let mut header = [0u8; 12];
                let mut file = std::fs::File::open(&path).map_err(|e| e.to_string())?;
                if file.read_exact(&mut header).is_err() { continue; }
                let supported = header.starts_with(b"\x89PNG\r\n\x1a\n") || header.starts_with(b"\xff\xd8\xff")
                    || header.starts_with(b"GIF87a") || header.starts_with(b"GIF89a") || header.starts_with(b"BM")
                    || (&header[..4] == b"RIFF" && &header[8..] == b"WEBP");
                if !supported { continue; }
                let name = format!("import_{}_{}.{}", chrono::Utc::now().timestamp_millis(), uuid::Uuid::new_v4(), ext);
                let target = destination.join(name);
                std::fs::copy(path, &target).map_err(|e| e.to_string())?;
                imported.push(target.to_string_lossy().into_owned());
            }
        }
        Ok(imported)
    }).await.map_err(|e| e.to_string())?
}

/// 获取正在运行的进程列表
#[tauri::command]
pub fn get_running_processes() -> Result<Vec<Value>, String> {
    let mut sys = System::new();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::new()
            .with_cpu()
            .with_memory()
            .with_cmd(sysinfo::UpdateKind::OnlyIfNotSet),
    );

    let mut processes: Vec<Value> = sys
        .processes()
        .iter()
        .map(|(pid, p)| {
            json!({
                "pid": pid.as_u32(),
                "name": p.name().to_string_lossy(),
                "cpu_usage": p.cpu_usage(),
                "memory": p.memory(),
                "command": p.cmd().iter().map(|c| c.to_string_lossy().to_string()).collect::<Vec<_>>(),
            })
        })
        .collect();
    processes.sort_by(|a, b| {
        let a_cpu = a.get("cpu_usage").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let b_cpu = b.get("cpu_usage").and_then(|v| v.as_f64()).unwrap_or(0.0);
        b_cpu.partial_cmp(&a_cpu).unwrap_or(std::cmp::Ordering::Equal)
    });
    processes.truncate(50);
    Ok(processes)
}

/// 打开应用程序
///
/// 安全策略：
/// - 拒绝绝对路径、UNC 路径、相对路径标记（`\..`、`/..`）
/// - 拒绝含 shell 元字符（`&`、`|`、`;`、`>`、`<`、`` ` ``、`$`、`%`、`(`、`)`）的输入
/// - 仅允许纯文件名（可带 `.exe` 后缀），由系统 PATH 解析
#[tauri::command]
pub fn open_application(name: String) -> Result<(), String> {
    tracing::info!("尝试打开应用: {}", name);

    // 安全校验：拒绝路径分隔符与 shell 元字符
    const FORBIDDEN_CHARS: &[char] = &['/', '\\', '&', '|', ';', '>', '<', '`', '$', '%', '(', ')', '"', '\''];
    if name.is_empty() || name.contains("..") || name.chars().any(|c| FORBIDDEN_CHARS.contains(&c)) {
        return Err(format!("拒绝打开应用：名称包含非法字符或路径分隔符: {}", name));
    }

    #[cfg(target_os = "windows")]
    {
        let cmd = if name.ends_with(".exe") {
            name.clone()
        } else {
            format!("{}.exe", name)
        };
        match crate::utils::process::silent_command(&cmd).spawn() {
            Ok(_) => return Ok(()),
            Err(e) => {
                return Err(format!("打开应用 {} 失败: {}", cmd, e));
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        match crate::utils::process::silent_command("open")
            .arg(format!("-a {}", name))
            .spawn()
        {
            Ok(_) => return Ok(()),
            Err(e) => return Err(format!("打开应用 {} 失败: {}", name, e)),
        }
    }
    #[cfg(target_os = "linux")]
    {
        match crate::utils::process::silent_command(&name).spawn() {
            Ok(_) => return Ok(()),
            Err(e) => return Err(format!("打开应用 {} 失败: {}", name, e)),
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        Err(format!("不支持当前操作系统打开应用: {}", name))
    }
}

/// 关闭应用程序
#[tauri::command]
pub fn close_application(name: String) -> Result<(), String> {
    tracing::info!("尝试关闭应用: {}", name);
    let target = if name.ends_with(".exe") {
        name.clone()
    } else {
        format!("{}.exe", name)
    };
    let mut sys = System::new();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::new(),
    );

    let mut killed = 0;
    for (_, p) in sys.processes() {
        let p_name = p.name().to_string_lossy().to_lowercase();
        if p_name == target.to_lowercase() || p_name == name.to_lowercase() {
            if p.kill() {
                killed += 1;
            }
        }
    }
    if killed > 0 {
        tracing::info!("已关闭 {} 个 {} 进程", killed, name);
        Ok(())
    } else {
        Err(format!("未找到运行中的应用: {}", name))
    }
}

/// Windows 相机闪光灯脚本。
///
/// 通过 WinRT MediaCapture 的 TorchControl 打开设备闪光灯，随后阻塞等待
/// stdin 关闭；父进程关闭管道（关灯/退出）时脚本会先关灯再释放相机。
#[cfg(target_os = "windows")]
const FLASHLIGHT_SCRIPT: &str = r#"$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$WarningPreference = 'SilentlyContinue'
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$methods = [System.WindowsRuntimeSystemExtensions].GetMethods()
$asOperation = $methods | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' } | Select-Object -First 1
$asAction = $methods | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncAction' } | Select-Object -First 1
function Await-Operation($operation, [Type]$type) {
  $task = $asOperation.MakeGenericMethod($type).Invoke($null, @($operation))
  $task.Wait(-1) | Out-Null
  return $task.Result
}
function Await-Action($action) {
  $task = $asAction.Invoke($null, @($action))
  $task.Wait(-1) | Out-Null
}
[Windows.Devices.Enumeration.DeviceInformation, Windows.Devices.Enumeration, ContentType = WindowsRuntime] | Out-Null
[Windows.Devices.Enumeration.DeviceClass, Windows.Devices.Enumeration, ContentType = WindowsRuntime] | Out-Null
[Windows.Media.Capture.MediaCapture, Windows.Media.Capture, ContentType = WindowsRuntime] | Out-Null
[Windows.Media.Capture.MediaCaptureInitializationSettings, Windows.Media.Capture, ContentType = WindowsRuntime] | Out-Null
[Windows.Media.Capture.MediaCaptureSharingMode, Windows.Media.Capture, ContentType = WindowsRuntime] | Out-Null
[Windows.Media.Capture.StreamingCaptureMode, Windows.Media.Capture, ContentType = WindowsRuntime] | Out-Null

$devices = Await-Operation ([Windows.Devices.Enumeration.DeviceInformation]::FindAllAsync([Windows.Devices.Enumeration.DeviceClass]::VideoCapture)) ([Windows.Devices.Enumeration.DeviceInformationCollection])
$tried = 0
foreach ($device in $devices) {
  if ($tried -ge 4) { break }
  $tried++
  $capture = $null
  try {
    $capture = New-Object Windows.Media.Capture.MediaCapture
    $settings = New-Object Windows.Media.Capture.MediaCaptureInitializationSettings
    $settings.VideoDeviceId = $device.Id
    $settings.StreamingCaptureMode = [Windows.Media.Capture.StreamingCaptureMode]::Video
    try { $settings.SharingMode = [Windows.Media.Capture.MediaCaptureSharingMode]::ExclusiveControl } catch { }
    Await-Action ($capture.InitializeAsync($settings))
    $torch = $capture.VideoDeviceController.TorchControl
    if ($torch -and $torch.Supported) {
      $torch.Enabled = $true
      [Console]::Out.WriteLine('ready')
      [Console]::Out.Flush()
      while ($null -ne [Console]::In.ReadLine()) { }
      $torch.Enabled = $false
      $capture.Dispose()
      exit 0
    }
    $capture.Dispose()
  } catch {
    if ($capture) { try { $capture.Dispose() } catch { } }
  }
}
[Console]::Out.WriteLine('unsupported')
[Console]::Out.Flush()
exit 2
"#;

#[cfg(target_os = "windows")]
static FLASHLIGHT_PROCESS: Lazy<Mutex<Option<std::process::Child>>> = Lazy::new(|| Mutex::new(None));

/// 关闭闪光灯进程：先关 stdin 让脚本自行关灯，超时后再强杀兜底。
#[cfg(target_os = "windows")]
fn stop_flashlight_process(child: &mut std::process::Child) {
    drop(child.stdin.take());
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() > Duration::from_millis(900) => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(30)),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }
}

/// 打开/关闭电脑相机的真实闪光灯。
#[tauri::command]
pub fn set_system_flashlight(enabled: bool) -> Result<(), String> {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = enabled;
        Err("系统闪光灯仅支持 Windows".into())
    }
    #[cfg(target_os = "windows")]
    {
        use std::io::{BufRead, BufReader};
        use std::process::Stdio;
        use std::sync::mpsc;

        let mut slot = FLASHLIGHT_PROCESS.lock();
        if !enabled {
            if let Some(mut child) = slot.take() {
                stop_flashlight_process(&mut child);
            }
            return Ok(());
        }
        if slot.is_some() {
            return Ok(());
        }

        let script_path = std::env::temp_dir().join("vivian-flashlight.ps1");
        std::fs::write(&script_path, FLASHLIGHT_SCRIPT)
            .map_err(|error| format!("写入闪光灯脚本失败: {error}"))?;
        let mut child = crate::utils::process::silent_command("powershell")
            .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("启动闪光灯失败: {error}"))?;

        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err("闪光灯进程没有输出".into());
        };
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            let result = reader.read_line(&mut line).map(|_| line.trim().to_string());
            let _ = sender.send(result);
        });

        match receiver.recv_timeout(Duration::from_secs(12)) {
            Ok(Ok(line)) if line == "ready" => {
                *slot = Some(child);
                Ok(())
            }
            Ok(Ok(line)) => {
                let _ = child.kill();
                let _ = child.wait();
                if line.starts_with("unsupported") {
                    Err("当前电脑没有可用的闪光灯（或相机权限未开启）".into())
                } else {
                    Err(format!("闪光灯启动失败: {line}"))
                }
            }
            Ok(Err(error)) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(format!("读取闪光灯状态失败: {error}"))
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                Err("闪光灯启动超时（相机可能被其他程序占用）".into())
            }
        }
    }
}
