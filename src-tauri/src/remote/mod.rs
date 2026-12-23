//! 远程访问 HTTP 服务端
//!
//! 在应用后台启动一个轻量 axum HTTP 服务，暴露聊天接口，并托管手机端 Web 前端。
//! 配合 Tailscale 等组网工具，手机可通过 Tailscale IP 直接访问电脑上的智能体。
//!
//! # API 端点
//!
//! | 路径 | 方法 | 说明 |
//! |------|------|------|
//! | `/` | GET | 手机端 Web 前端 |
//! | `/api/health` | GET | 健康检查 |
//! | `/api/characters` | GET | 角色列表 |
//! | `/api/characters/:id/presence` | GET | 在场状态 |
//! | `/api/characters/:id/mood` | GET | 心情状态 |
//! | `/api/characters/:id/relationship` | GET | 关系状态 |
//! | `/api/characters/:id/environment` | GET | 环境信息 |
//! | `/api/characters/:id/mind` | GET | 心智快照 |
//! | `/api/characters/:id/history` | GET | 聊天历史 |
//! | `/api/characters/:id/memories` | GET | 记忆列表 |
//! | `/api/characters/:id/memory` | GET | 与桌面一致的完整记忆和原始会话 |
//! | `/api/characters/:id/memory/conversations/:conversation_id/summarize` | POST | 整理或继续整理会话 |
//! | `/api/characters/:id/profile/discovery` | GET/POST | 兴趣画像与确认/移除/导入 |
//! | `/api/characters/:id/stickers/:sticker_id/:version` | GET | 版本化贴纸资源 |
//! | `/api/characters/:id/diary` | GET | 日记列表 |
//! | `/api/chat` | POST | 发送消息（非流式，含渠道参数） |
//! | `/api/asr` | POST | 语音转文字（base64 f32 PCM） |
//! | `/api/characters/:id/chat/image` | POST | 发送图片消息（base64 → 视觉回复） |
//! | `/api/characters/:id/stop` | POST | 停止生成 |
//! | `/api/characters/:id/presence` | POST | 设置在场状态 |
//! | `/api/config` | GET | 获取完整配置 |
//! | `/api/characters/:id/notes` | GET/POST | 笔记列表 / 创建 |
//! | `/api/characters/:id/notes/:note_id` | GET/PUT/DELETE | 笔记详情 / 更新 / 删除 |
//! | `/api/characters/:id/notes/:note_id/html` | GET | 渲染笔记为 HTML 页面 |
//! | `/api/todos` | GET/POST | 待办列表 / 添加 |
//! | `/api/todos/:id` | PUT/DELETE | 更新 / 删除待办 |
//! | `/api/todos/:id/complete` | POST | 完成待办 |
//! | `/api/tasks` | GET/POST | 定时任务列表 / 添加提醒 |
//! | `/api/tasks/:id` | DELETE | 取消定时任务 |
//! | `/api/tasks/:id/pause` `/resume` | POST | 暂停 / 恢复定时任务 |
//! | `/api/characters/:id/profile` | GET | 用户画像 |
//! | `/api/characters/:id/profile/types` | GET | 事实类型 |
//! | `/api/characters/:id/profile/:type` | PUT/DELETE | 设置 / 删除事实 |
//! | `/api/characters/:id/profile/:type/pin` | POST | 锁定 / 解锁事实 |
//! | `/api/toasts` | GET | 拉取通知（增量） |
//! | `/api/confirmations` | GET | pending 工具确认列表 |
//! | `/api/confirmations/:id` | POST | 解决工具确认 |
//! | `/api/work/sessions` | GET/POST | 工作会话列表 / 新建标准会话 |
//! | `/api/work/sessions/:id` | GET | 工作消息、进度、产物与待回答问题 |
//! | `/api/work/sessions/:id/send` | POST | 继续工作会话 |
//! | `/api/work/sessions/:id/stop` | POST | 停止工作会话 |
//! | `/api/work/sessions/:id/answer` | POST | 回答当前会话的问题 |
//!
//! 静态资源与用户文件：
//! | 路由 | 方法 | 说明 |
//! |---|---|---|
//! | `/remote/model/{path}` | GET | 角色资源（主图集 / 预烤动图 / 眨眼眼区补丁 / 头像） |
//! | `/remote/image/{path}` | GET | 用户数据目录 `images/` 下的聊天图片 |
//! | `/remote/audio/{path}` | GET | 用户数据目录 `audio/` 下的语音消息 |
//!
//! `/api/characters` 额外下发每个角色的 `skin`：`accent`、`bubble_theme`、`blink`
//! （idle 姿态的眼区补丁几何）与 `motions`（动作名 → 总时长 / 是否循环 / 是否有预烤动图），
//! 手机端据此上色、眨眼与播放动图；`/api/characters/:id/history` 则带上 `sticker` /
//! `audio_path` / `duration`，让历史里的贴纸与语音能还原成对应气泡。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::Response,
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use tower_http::services::ServeDir;
use tracing::info;

use crate::conversation::{CONVERSATION_MANAGER, ResponseMode};
use crate::cross_character;
use crate::memory::types::MemoryType;
use crate::state::AppState;
use crate::types::response::MessageImage;

/// base64 编解码（与 commands/speech.rs 使用方式一致）
use base64::Engine as _;

// ── 请求类型 ──────────────────────────────────────────────────

/// 聊天请求
#[derive(Deserialize)]
pub struct ChatRequest {
    pub message: String,
    pub character_id: Option<String>,
    /// 消息渠道：direct / wechat（默认 wechat）
    #[serde(default = "default_channel")]
    pub channel: String,
}

fn default_channel() -> String {
    "wechat".to_string()
}

/// 语音转文字请求（base64 f32 PCM，16kHz 单声道）
#[derive(Deserialize)]
pub struct AsrRequest {
    pub samples_b64: String,
}

/// 图片消息请求（base64 data URL）
#[derive(Deserialize)]
pub struct ImageChatRequest {
    /// 图片 data URL，形如 `data:image/png;base64,....`
    pub image_data: String,
    pub character_id: Option<String>,
    /// 消息渠道：direct / wechat（默认 wechat）
    #[serde(default = "default_channel")]
    pub channel: String,
    /// 可选的附加文字说明
    #[serde(default)]
    pub message: String,
}

/// 设置在场状态请求
#[derive(Deserialize)]
pub struct SetPresenceRequest {
    pub target: String,
}

/// 共享的应用状态
#[derive(Clone)]
pub struct RemoteAppState {
    pub app_state: Arc<AppState>,
}

/// 全局 AppHandle（lib.rs setup 注入，供 emit 事件的工作端点使用）
static APP_HANDLE: OnceLock<tauri::AppHandle> = OnceLock::new();

/// 注入 AppHandle（lib.rs setup 调用一次）
pub fn set_app_handle(handle: tauri::AppHandle) {
    let _ = APP_HANDLE.set(handle);
}

// ── 远程 toast 通知队列 ─────────────────────────────────────────

/// 单条远程通知（供手机端轮询展示）
#[derive(Debug, Clone, Serialize)]
pub struct RemoteToast {
    pub id: u64,
    /// 类型：proactive（主动消息） / confirmation（工具确认） / system（系统提醒）
    pub kind: String,
    pub title: String,
    pub body: String,
    pub char_id: String,
    pub timestamp: f64,
    pub payload: serde_json::Value,
}

static NEXT_TOAST_ID: AtomicU64 = AtomicU64::new(1);
static TOAST_QUEUE: OnceLock<Mutex<Vec<RemoteToast>>> = OnceLock::new();
/// 队列容量：超出后丢弃最旧的
const TOAST_MAX: usize = 100;

/// 远程 HTTP 通道等待角色 `think_lock` 的上限（秒）。
///
/// 与本地聊天命令同理：正常排队只应等待前一个请求的 think 时长，超过上限说明持锁方
/// 已经卡死。HTTP 侧不能无限挂起，超时直接返回 503，让调用方自行重试。
const REMOTE_THINK_LOCK_WAIT_SECS: u64 = 90;

fn toast_queue_lock() -> &'static Mutex<Vec<RemoteToast>> {
    TOAST_QUEUE.get_or_init(|| Mutex::new(Vec::new()))
}

/// 压入一条远程通知（供主动消息 / 提醒等 emit 点调用）
pub fn push_toast(
    kind: &str,
    title: &str,
    body: &str,
    char_id: &str,
    payload: serde_json::Value,
) -> u64 {
    let id = NEXT_TOAST_ID.fetch_add(1, Ordering::Relaxed);
    let toast = RemoteToast {
        id,
        kind: kind.to_string(),
        title: title.to_string(),
        body: body.to_string(),
        char_id: char_id.to_string(),
        timestamp: chrono::Local::now().timestamp() as f64,
        payload,
    };
    let mut q = match toast_queue_lock().lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    q.push(toast);
    if q.len() > TOAST_MAX {
        let excess = q.len() - TOAST_MAX;
        q.drain(..excess);
    }
    id
}

/// 列出自 `since_id` 之后的所有通知（用于增量拉取）
pub fn list_toasts(since_id: u64) -> Vec<RemoteToast> {
    let q = match toast_queue_lock().lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let all: Vec<RemoteToast> = q.clone();
    all.into_iter().filter(|t| t.id > since_id).collect()
}


// ── 通用工具 ──────────────────────────────────────────────────

fn err_status(e: impl std::fmt::Display) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

/// 检查主 LLM API 是否已配置
fn main_api_configured(state: &AppState) -> bool {
    if let Some(router) = state.model_router.read().as_ref() {
        return router.has_main_provider();
    }
    false
}

// ── Handler ───────────────────────────────────────────────────

/// 健康检查
async fn health_check(State(state): State<RemoteAppState>) -> Json<serde_json::Value> {
    let chars = state.app_state.characters.read();
    let character_list: Vec<serde_json::Value> = chars
        .values()
        .map(|c| {
            let presence = &c.brain.presence;
            let current = presence.current();
            serde_json::json!({
                "id": c.id,
                "name": c.name,
                "online": *c.online.read(),
                "presence": current.as_str(),
                "presence_display": current.display_zh(),
            })
        })
        .collect();
    let initialized = state.app_state.is_initialized();
    drop(chars);

    Json(serde_json::json!({
        "status": "ok",
        "initialized": initialized,
        "api_configured": main_api_configured(&state.app_state),
        "characters": character_list,
    }))
}

/// 眨眼补丁几何（与桌面同一份数据）
///
/// 眨眼在桌面上不是整帧动画：`<角色>-blink-eyes.webp` 是每行 5 格、每格 168×112 的
/// **眼区重绘补丁**，按姿态所在行取，叠在图集格位之上。手机端要复现同一个动作就得知道
/// 补丁落点，这份表只存在于前端数据里，后端直接引用同一份文件，避免两边各抄一遍坐标。
static BLINK_PATCHES: OnceLock<serde_json::Value> = OnceLock::new();

fn blink_patches() -> &'static serde_json::Value {
    BLINK_PATCHES.get_or_init(|| {
        serde_json::from_str(include_str!("../../../src/chibi/blinkPatches.json"))
            .expect("blink patches are valid JSON")
    })
}

/// 角色包自带的外观（气泡配色/主色）、可播动作与 idle 姿态的眨眼补丁
fn character_skin(id: &str) -> serde_json::Value {
    let package = crate::character_packages::active()
        .into_iter()
        .find(|package| package.id == id);
    let presentation = package
        .as_ref()
        .map(|package| package.presentation.clone())
        .unwrap_or(serde_json::Value::Null);
    // 动作表只下发手机端需要的那几个数：总时长、是否循环、有没有预烤动图。
    // 完整 durations 每角色上百个数字，手机上也只是拿来撑时长，没必要整包塞过去。
    let mut motions = serde_json::Map::new();
    if let Some(package) = package.as_ref() {
        for (name, spec) in &package.animations {
            let total: u64 = spec["durations"]
                .as_array()
                .map(|values| values.iter().filter_map(|v| v.as_u64()).sum())
                .unwrap_or(0);
            let clip = package
                .files
                .contains_key(&format!("assets/chibi/{id}-{name}-animated.webp"))
                || package
                    .files
                    .contains_key(&format!("assets/chibi/motion/{id}/{id}-{name}-animated.webp"));
            motions.insert(
                name.clone(),
                serde_json::json!({
                    "ms": total,
                    "loop": spec["loop"].as_bool().unwrap_or(false),
                    "clip": clip,
                }),
            );
        }
    }
    let idle_asset = package
        .as_ref()
        .and_then(|pkg| {
            [
                format!("assets/chibi/{id}-idle-animated.webp"),
                format!("assets/chibi/{id}-idle-sheet.webp"),
            ]
            .into_iter()
            .find(|rel| pkg.files.contains_key(rel))
            .map(|rel| format!("/remote/model/{}", rel.trim_start_matches("assets/")))
        })
        .unwrap_or_else(|| format!("/remote/model/chibi/{id}-idle-sheet.webp"));
    let blink = presentation
        .get("blinkPatches")
        .and_then(|map| map.get("idle"))
        .cloned()
        .or_else(|| blink_patches().get(format!("{id}:idle")).cloned())
        .unwrap_or(serde_json::Value::Null);
    serde_json::json!({
        "accent": presentation.get("accent").cloned().unwrap_or(serde_json::Value::Null),
        "bubble_theme": presentation.get("bubbleTheme").cloned().unwrap_or(serde_json::Value::Null),
        "idle_asset": idle_asset,
        "blink": blink,
        "motions": motions,
    })
}

/// 角色列表
async fn list_characters(
    State(state): State<RemoteAppState>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let chars = state.app_state.characters.read();
    let active_id = state.app_state.active_character_id.read().clone();
    let list: Vec<serde_json::Value> = chars
        .values()
        .map(|c| {
            let presence = &c.brain.presence;
            let current = presence.current();
            serde_json::json!({
                "id": c.id,
                "name": c.name,
                "online": *c.online.read(),
                "presence": current.as_str(),
                "presence_display": current.display_zh(),
                "can_direct": current.can_direct(),
                "is_in_presence": current.is_in_presence(),
                "since": presence.since(),
                "elapsed_seconds": presence.elapsed_seconds(),
                "skin": character_skin(&c.id),
            })
        })
        .collect();
    drop(chars);
    Ok(Json(serde_json::json!({
        "active_id": active_id,
        "characters": list,
    })))
}

/// 获取角色在场状态
async fn get_presence(
    State(state): State<RemoteAppState>,
    Path(char_id): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let instance = state
        .app_state
        .get_character(Some(&char_id))
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    let presence = &instance.brain.presence;
    let current = presence.current();
    Ok(Json(serde_json::json!({
        "character_id": presence.char_id(),
        "state": current.as_str(),
        "display_zh": current.display_zh(),
        "can_direct": current.can_direct(),
        "is_in_presence": current.is_in_presence(),
        "since": presence.since(),
        "elapsed_seconds": presence.elapsed_seconds(),
    })))
}

/// 获取角色心情状态
async fn get_mood(
    State(state): State<RemoteAppState>,
    Path(char_id): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let instance = state
        .app_state
        .get_character(Some(&char_id))
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    let mood = instance.brain.psychology.compute_mood();
    Ok(Json(serde_json::json!({
        "primary_emotion": mood.primary_emotion.as_str(),
        "secondary_emotion": mood.secondary_emotion.as_str(),
        "valence": mood.valence,
        "arousal": mood.arousal,
        "primary_intensity": mood.primary_intensity,
        "fatigue": mood.fatigue,
        "stress": mood.stress,
        "relationship_score": mood.relationship_score,
    })))
}

/// 获取角色关系状态
async fn get_relationship(
    State(state): State<RemoteAppState>,
    Path(char_id): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let instance = state
        .app_state
        .get_character(Some(&char_id))
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    let rel = instance.brain.psychology.relationship();
    Ok(Json(serde_json::json!({
        "intimacy": rel.intimacy * 100.0,
        "trust": rel.trust * 100.0,
        "respect": rel.respect * 100.0,
        "dependency": rel.dependency * 100.0,
        "familiarity": rel.familiarity * 100.0,
        "interaction_count": rel.interaction_count,
        "consecutive_positive": rel.consecutive_positive,
        "consecutive_negative": rel.consecutive_negative,
        "permanent_stage": rel.permanent_stage.as_str(),
        "temporary_stage": rel.temporary_stage.as_ref().map(|t| t.as_str()),
    })))
}

/// 获取角色环境信息
async fn get_environment(
    State(state): State<RemoteAppState>,
    Path(char_id): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let instance = state
        .app_state
        .get_character(Some(&char_id))
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    let info = instance.brain.environment.get_environment_info();
    Ok(Json(serde_json::json!({
        "current_window": info.current_window,
        "system_time": info.system_time,
        "cpu_usage": info.cpu_usage,
        "memory_usage": info.memory_usage,
        "battery_level": info.battery_level,
        "is_plugged_in": info.is_plugged_in,
        "network_status": info.network_status,
        "keyboard_idle_seconds": info.keyboard_idle_seconds,
    })))
}

/// 获取角色心智快照
async fn get_mind(
    State(state): State<RemoteAppState>,
    Path(char_id): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let instance = state
        .app_state
        .get_character(Some(&char_id))
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    let brain = instance.brain.clone();

    let attention_top: Vec<serde_json::Value> = brain
        .mind
        .attention_top_n(5)
        .into_iter()
        .map(|(entity, weight)| {
            serde_json::json!({ "entity": entity, "weight": weight })
        })
        .collect();

    let goals: Vec<serde_json::Value> = brain
        .mind
        .goals
        .read()
        .active_top_n(3)
        .into_iter()
        .map(|g| {
            serde_json::json!({
                "id": g.id,
                "description": g.description,
                "priority": g.priority,
                "active": g.active,
            })
        })
        .collect();

    let current_thought = brain.mind.current_thought_snapshot().unwrap_or_default();
    let inner_monologue_enabled = brain.config.world.enable_inner_monologue;

    Ok(Json(serde_json::json!({
        "character_id": instance.id,
        "character_name": instance.name,
        "attention_top": attention_top,
        "goals": goals,
        "current_thought": current_thought,
        "inner_monologue_enabled": inner_monologue_enabled,
    })))
}

/// 获取聊天历史（可按渠道过滤）
#[derive(Deserialize)]
pub struct HistoryQuery {
    pub limit: Option<usize>,
    /// 渠道过滤：wechat / direct，缺省返回全部
    pub channel: Option<String>,
}

async fn get_history(
    State(state): State<RemoteAppState>,
    Path(char_id): Path<String>,
    Query(query): Query<HistoryQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let instance = state
        .app_state
        .get_character(Some(&char_id))
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    let dialogue = instance.brain.dialogue.clone();
    let limit = query.limit.unwrap_or(50);
    let channel_filter = query.channel.clone();
    let entries = tokio::task::spawn_blocking(move || dialogue.get_all_history())
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("任务执行失败: {}", e)))?
        .map_err(err_status)?;
    let values: Vec<serde_json::Value> = entries
        .into_iter()
        .rev()
        .filter(|e| {
            // 按渠道过滤（取最新优先，先过滤再 take limit）
            match &channel_filter {
                Some(ch) => e
                    .metadata
                    .get("channel")
                    .and_then(|v| v.as_str())
                    .map_or(false, |c| c == ch),
                None => true,
            }
        })
        .take(limit)
        .map(|e| {
            serde_json::json!({
                "id": e.id,
                "role": e.role,
                "content": e.content,
                "timestamp": e.timestamp,
                "session_id": e.session_id,
                "channel": e.metadata.get("channel"),
                "kind": e.metadata.get("kind"),
                "image_path": e.metadata.get("image_path"),
                // 贴纸与语音是两条独立的消息形态，桌面端各自渲染成气泡；
                // 手机端此前只拿到 kind 标签，无法还原这两种气泡。
                "sticker": e.metadata.get("sticker"),
                "audio_path": e.metadata.get("audio_path"),
                "duration": e.metadata.get("duration"),
            })
        })
        .collect();
    Ok(Json(serde_json::json!({ "history": values })))
}

/// 获取记忆列表
#[derive(Deserialize)]
pub struct MemoriesQuery {
    pub limit: Option<usize>,
}

async fn get_memories(
    State(state): State<RemoteAppState>,
    Path(char_id): Path<String>,
    Query(query): Query<MemoriesQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let instance = state
        .app_state
        .get_character(Some(&char_id))
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    let memory = &instance.brain.memory;
    let items = memory.get_all_memories().await.map_err(err_status)?;
    let limit = query.limit.unwrap_or(30);
    let values: Vec<serde_json::Value> = items
        .iter()
        .rev()
        .filter(|m| crate::memory::provenance::visible_in_memory_page(&m.metadata))
        .take(limit)
        .map(|m| {
            serde_json::json!({
                "id": m.id,
                "content": m.content,
                "timestamp": m.timestamp,
                "memory_type": format!("{:?}", m.memory_type),
                "importance": m.importance,
                "tags": m.tags,
                "metadata": m.metadata,
            })
        })
        .collect();
    Ok(Json(serde_json::json!({ "memories": values })))
}

/// Desktop-aligned full view: facts and summaries retain their evidence and hook fields.
/// Conversations come from original history, including messages not flushed to disk yet.
async fn get_memory_view(
    State(state): State<RemoteAppState>,
    Path(char_id): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let instance = state.app_state.get_character(Some(&char_id))
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    let items = instance.brain.memory.get_all_memories().await.map_err(err_status)?;
    let memories: Vec<_> = items.into_iter()
        .filter(|m| crate::memory::provenance::visible_in_memory_page(&m.metadata))
        .map(|mut m| { m.embedding = None; m }).collect();
    let conversations = instance.brain.dialogue.visible_memory_conversations().map_err(err_status)?;
    Ok(Json(serde_json::json!({ "memories": memories, "conversations": conversations })))
}

async fn summarize_memory_conversation(
    State(state): State<RemoteAppState>,
    Path((char_id, conversation_id)): Path<(String, String)>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let instance = state.app_state.get_character(Some(&char_id))
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    let chain = instance.brain.chat_chain.as_ref()
        .ok_or((StatusCode::SERVICE_UNAVAILABLE, "记忆整理尚未初始化".to_string()))?;
    let item = chain.pipeline.summarize_session(&instance.brain.memory, &conversation_id)
        .await.map_err(err_status)?;
    Ok(Json(serde_json::to_value(item).map_err(err_status)?))
}

async fn list_agreements(State(state): State<RemoteAppState>,Path(character): Path<String>)
    -> Result<Json<serde_json::Value>,(StatusCode,String)> {
    let memory=state.app_state.get_character(Some(&character)).map_err(|e|(StatusCode::NOT_FOUND,e))?.brain.memory.clone();
    Ok(Json(serde_json::json!({"agreements":memory.ongoing_task_memories().into_iter().map(|item|
        serde_json::json!({"id":item.id,"task":item.metadata["ongoing_task"]})).collect::<Vec<_>>()})))
}
#[derive(Deserialize)]
struct AgreementCreateRequest {title:String,goal:String,trigger:String}
async fn create_agreement(State(state): State<RemoteAppState>,Path(character): Path<String>,Json(req):Json<AgreementCreateRequest>)
    -> Result<Json<serde_json::Value>,(StatusCode,String)> {
    let memory=state.app_state.get_character(Some(&character)).map_err(|e|(StatusCode::NOT_FOUND,e))?.brain.memory.clone();
    let id=tokio::task::spawn_blocking(move ||memory.create_agreement(&req.title,&req.goal,&req.trigger)).await.map_err(err_status)?.map_err(err_status)?
        .ok_or((StatusCode::CONFLICT,"约定未保存，请刷新后重试".into()))?;
    Ok(Json(serde_json::json!({"id":id})))
}
#[derive(Deserialize)]
struct AgreementStateRequest {revision:u64,status:crate::memory::ongoing_tasks::Status}
async fn set_agreement_state(State(state): State<RemoteAppState>,Path((character,id)): Path<(String,String)>,Json(req):Json<AgreementStateRequest>)
    -> Result<Json<serde_json::Value>,(StatusCode,String)> {
    let memory=state.app_state.get_character(Some(&character)).map_err(|e|(StatusCode::NOT_FOUND,e))?.brain.memory.clone();
    let changed=tokio::task::spawn_blocking(move ||memory.set_agreement_state(&id,req.revision,req.status)).await.map_err(err_status)?.map_err(err_status)?;
    Ok(Json(serde_json::json!({"changed":changed})))
}

async fn get_discovery_profile(
    State(state): State<RemoteAppState>,
    Path(char_id): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    state.app_state.get_character(Some(&char_id)).map_err(|e| (StatusCode::NOT_FOUND, e))?;
    let profile = crate::commands::discovery::get_discovery_profile(char_id).map_err(err_status)?;
    Ok(Json(serde_json::to_value(profile).map_err(err_status)?))
}

async fn get_memory_sticker(
    State(state): State<RemoteAppState>,
    Path((char_id, sticker_id, version)): Path<(String, String, String)>,
) -> Result<Response, (StatusCode, String)> {
    state.app_state.get_character(Some(&char_id)).map_err(|e| (StatusCode::NOT_FOUND, e))?;
    let sticker = crate::stickers::StickerRef {
        id: sticker_id, character_id: char_id, version, label: String::new(), meaning: String::new(),
    };
    let source = crate::stickers::get_sticker_data_url(sticker)
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    if let Some(path) = source.strip_prefix('/') {
        return Ok(get_model_asset(Path(path.to_string())).await);
    }
    let (encoded, content_type) = if let Some(data) = source.strip_prefix("data:image/png;base64,") {
        (data, "image/png")
    } else if let Some(data) = source.strip_prefix("data:image/webp;base64,") {
        (data, "image/webp")
    } else { return Err((StatusCode::NOT_FOUND, "贴纸资源不可用".to_string())); };
    let bytes = base64::engine::general_purpose::STANDARD.decode(encoded).map_err(err_status)?;
    Response::builder().header("Content-Type", content_type)
        .header("Cache-Control", "private, max-age=86400")
        .body(Body::from(bytes)).map_err(err_status)
}

#[derive(Deserialize)]
struct DiscoveryActionRequest {
    action: String,
    #[serde(default)]
    value: String,
    #[serde(default)]
    response: String,
}

async fn update_discovery_profile(
    State(state): State<RemoteAppState>,
    Path(char_id): Path<String>,
    Json(req): Json<DiscoveryActionRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    state.app_state.get_character(Some(&char_id)).map_err(|e| (StatusCode::NOT_FOUND, e))?;
    use crate::commands::discovery;
    let result = match req.action.as_str() {
        "remove_interest" => discovery::remove_discovery_interest(char_id, req.value).map(|_| String::new()),
        "remove_dislike" => discovery::remove_discovery_dislike(char_id, req.value).map(|_| String::new()),
        "add_dislike" => discovery::add_discovery_dislike(char_id, req.value).map(|_| String::new()),
        "respond_probe" => discovery::respond_interest_probe(char_id, req.value, req.response),
        "import_bangumi" => discovery::bootstrap_from_bangumi(char_id, req.value).await.map(|domains| format!("已导入 {} 个兴趣域", domains.len())),
        "get_duty" => discovery::get_discovery_duty(char_id)
            .and_then(|v| serde_json::to_string(&v).map_err(|e| e.to_string())),
        "set_duty_quota" => req
            .value
            .trim()
            .parse::<usize>()
            .map_err(|_| "quota 必须是数字".to_string())
            .and_then(|q| discovery::set_discovery_duty_quota(char_id, q))
            .and_then(|v| serde_json::to_string(&v).map_err(|e| e.to_string())),
        "run_duty" => discovery::run_discovery_duty(char_id).await.map(|o| o.reason),
        _ => return Err((StatusCode::BAD_REQUEST, "未知的兴趣画像操作".to_string())),
    }.map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(serde_json::json!({ "ok": true, "result": result })))
}

/// 获取日记列表
#[derive(Deserialize)]
pub struct DiaryQuery {
    pub date: Option<String>,
}

async fn get_diary(
    State(state): State<RemoteAppState>,
    Path(char_id): Path<String>,
    Query(query): Query<DiaryQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let instance = state
        .app_state
        .get_character(Some(&char_id))
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    let cid = instance.id.clone();
    let entries = tokio::task::spawn_blocking(move || {
        crate::diary::get_entries(&cid, query.date.as_deref())
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("任务执行失败: {}", e)))?
    .map_err(err_status)?;
    let values: Vec<serde_json::Value> = entries
        .into_iter()
        .map(|e| serde_json::to_value(&e).unwrap_or(serde_json::json!({})))
        .collect();
    Ok(Json(serde_json::json!({ "diaries": values })))
}

/// 设置在场状态
async fn set_presence(
    State(state): State<RemoteAppState>,
    Path(char_id): Path<String>,
    Json(req): Json<SetPresenceRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let instance = state
        .app_state
        .get_character(Some(&char_id))
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    let target_state = crate::presence::PresenceState::from_str(&req.target);
    let event = instance.brain.presence.transition(
        target_state,
        crate::presence::PresenceChangeReason::UserInteraction,
    );

    // 任务进行中切回 Online 时被延迟
    if event.is_none() && target_state == crate::presence::PresenceState::Online {
        return Ok(Json(serde_json::json!({
            "changed": false,
            "deferred": true,
            "current": instance.brain.presence.current().as_str(),
        })));
    }

    let current = instance.brain.presence.current();
    Ok(Json(serde_json::json!({
        "changed": event.is_some(),
        "current": current.as_str(),
        "display_zh": current.display_zh(),
    })))
}

/// 停止生成
async fn stop_generation(
    State(state): State<RemoteAppState>,
    Path(char_id): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    state.app_state.set_generation_cancel(&char_id, true);
    Ok(Json(serde_json::json!({ "stopped": true })))
}

/// 发送消息（非流式，返回完整响应）
///
/// 完整复刻 send_message_stream 的核心流程：
/// - 会话生命周期（start_or_continue → update_after_round → 意图判断 close）
/// - 在场状态唤醒（Rest/Offline → Online）
/// - World Model 上下文抽取
/// - 焦点租约（屏蔽其他角色主动打断）
/// - Busy 状态延后处理
/// - URL 知识抓取入库
/// - 旁观记忆（direct 渠道）
/// - 人格卡片轮次递增
async fn chat_handler(
    State(state): State<RemoteAppState>,
    Json(req): Json<ChatRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    if matches!(req.channel.as_str(), "direct" | "broadcast") {
        let app = APP_HANDLE.get().ok_or((StatusCode::SERVICE_UNAVAILABLE, "应用尚未就绪".to_string()))?;
        let replies = Box::pin(crate::commands::chat::send_spoken_turn(&state.app_state, app, req.message, None, None))
            .await.map_err(|error| (StatusCode::BAD_REQUEST, error))?;
        return Ok(Json(serde_json::json!({"replies":replies})));
    }
    let char_id = req
        .character_id
        .clone()
        .unwrap_or_else(|| state.app_state.active_character_id.read().clone());

    if req.message.trim().is_empty() {
        return Err((StatusCode::BAD_REQUEST, "消息不能为空".to_string()));
    }

    let _foreground = state.app_state.session_coordinator.background_priority().enter();

    if !main_api_configured(&state.app_state) {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "主 LLM API 未配置".to_string(),
        ));
    }

    let instance = state
        .app_state
        .get_character(req.character_id.as_deref())
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    let brain = instance.brain.clone();
    let channel_str = req.channel.clone();
    let message = req.message.clone();

    // ── 渠道限制：direct 在 Offline 状态拒绝 ──
    let current_presence = brain.presence.current();
    let is_busy = current_presence == crate::presence::PresenceState::Busy;

    if channel_str == "direct" && !current_presence.can_direct() {
        let hint = match current_presence {
            crate::presence::PresenceState::Offline => "对方不在，发微信留言",
            _ => "对方不在场，发微信吧",
        };
        return Err((
            StatusCode::FORBIDDEN,
            format!("{}: {}", hint, current_presence.display_zh()),
        ));
    }

    if let Some(app) = APP_HANDLE.get() {
        crate::commands::chat::emit_channel_activity(app, &char_id, &channel_str);
    }

    // ── Busy 状态下微信消息延后处理 ──
    if is_busy && channel_str == "wechat" {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(120);
        loop {
            if brain.presence.current() != crate::presence::PresenceState::Busy {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
    }

    // ── 用户交互唤醒：从 Rest/Offline 回到 Online ──
    if let Some(event) = brain.presence.wake_on_user_interaction() {
        brain.proactive.signal_waking_up();
        crate::commands::presence::record_presence_memory(&brain, &char_id, &event);
    }

    // ── 设置渠道 ──

    // ── 串行化 brain.think ──
    // 等待必须有上限：持锁方一旦卡死，无超时的 lock().await 会让 HTTP 请求永久挂起。
    let pending_input = state.app_state.session_coordinator.signal_user_input(&char_id);
    let _foreground = state.app_state.session_coordinator.background_priority().enter();
    state.app_state.interrupt_companion_execution(&char_id);
    let _brain_lock = instance.think_lock.clone();
    let _brain_guard = match tokio::time::timeout(
        std::time::Duration::from_secs(REMOTE_THINK_LOCK_WAIT_SECS),
        _brain_lock.lock(),
    )
    .await
    {
        Ok(guard) => guard,
        Err(_) => {
            tracing::warn!(
                "[Remote] 角色 {} 的 think_lock 等待超过 {}s，返回 503",
                char_id,
                REMOTE_THINK_LOCK_WAIT_SECS
            );
            return Err((
                StatusCode::SERVICE_UNAVAILABLE,
                "角色当前正忙，请稍后重试".to_string(),
            ));
        }
    };
    state.app_state.reset_generation_cancel(&char_id);
    let channel_guard = state.app_state.session_coordinator.enter_channel(&brain.dialogue, &channel_str);

    // ── 会话生命周期：获取或创建会话 ──
    let conv = CONVERSATION_MANAGER
        .start_or_continue("user", &char_id, &message)
        .unwrap_or_else(|| {
            CONVERSATION_MANAGER.force_new_session("user", &char_id, &message)
        });
    CONVERSATION_MANAGER.touch_user_message(&char_id);
    let _session_guard = state.app_state.session_coordinator.enter_user_turn(&char_id, &conv.id, &brain.memory, &brain.dialogue);
    pending_input.admitted();
    brain.presence.record_user_interaction();

    // ── World Model：抽取预期回归时间等 ──
    brain.world_state.ingest_dialogue(&message);

    // ── 焦点租约：think 期间屏蔽其他角色主动打断 ──
    let _focus_lease = crate::commands::proactive::FocusLeaseGuard::acquire(&char_id);

    // ── Busy 状态下 direct 渠道：注入忙碌被呼唤的语境 ──
    let think_input = if is_busy && channel_str == "direct" {
        format!("（你从忙碌状态下被用户呼唤）\n{}", message)
    } else {
        message.clone()
    };

    // 仅本次用户消息期间转发路由回退事件。
    state.app_state.forward_route_fallback_events(true);

    let result = brain.think(&think_input, false).await;
    drop(_focus_lease);

    state.app_state.forward_route_fallback_events(false);

    // ── 会话生命周期：think 完成后更新会话状态 + 意图判断 ──
    {
        let response_mode = result.as_ref().ok().map(|r| r.response_mode.clone()).unwrap_or_else(|| "speak".to_string());
        let reply_text = result.as_ref().ok().map(|r| r.text.clone()).unwrap_or_default();
        let mode = ResponseMode::from_str(&response_mode);
        let _ = CONVERSATION_MANAGER.update_after_round(
            &conv.id,
            mode,
            if mode.needs_speech() { Some(&reply_text) } else { None },
            &message,
        );

        // 意图判断
        let history: Vec<String> = brain.dialogue.get_history().iter().map(|m| m.content.clone()).collect();
        let judge = crate::dialogue::intent_judge::IntentJudge::new(
            state.app_state.model_router.read().as_ref().map(|r| std::sync::Arc::new(r.clone())),
        );
        let user_close = judge.judge_close_reason(&message, &history).await;
        let agent_close = if user_close.is_none() {
            judge.judge_close_reason(&reply_text, &history).await
        } else {
            None
        };
        if let Some(reason) = user_close.or(agent_close) {
            let closed_conv = CONVERSATION_MANAGER.close_with_reason(&conv.id, reason);
            // Episode 封包
            if let Some(closed) = closed_conv {
                let memory_ids = CONVERSATION_MANAGER.get_session_memory_ids(&closed.id);
                if !memory_ids.is_empty() || closed.rounds > 0 {
                    if let Some(ep_store) = brain.memory.episode_store() {
                        let timestamps = vec![closed.created_at, closed.last_active_at];
                        let importances = vec![0.5];
                        let topic = if closed.topic.is_empty()
                            || closed.topic == "(无话题)"
                            || closed.topic == crate::conversation::manager::TOPIC_PENDING
                        {
                            None
                        } else {
                            Some(closed.topic.clone())
                        };
                        ep_store.seal_episode(memory_ids, &timestamps, &importances, topic, None, &[]);
                    }
                }
                brain.mind.clear_working_memory();
            }
            // 用户说"去忙了" → 角色也跟着去做自己的事
            if matches!(
                reason,
                crate::conversation::CloseReason::Interrupted | crate::conversation::CloseReason::GoodBye
            ) {
                let _ = brain.presence.transition(
                    crate::presence::PresenceState::Busy,
                    crate::presence::PresenceChangeReason::UserLeft,
                );
            }
        }
    }

    // 清理流式回调 + 重置渠道
    brain.set_stream_emitter(None);
    drop(channel_guard);
    drop(_session_guard);
    let was_cancelled = state.app_state.is_generation_cancelled(&char_id);
    drop(_brain_guard);

    // 检查取消
    if was_cancelled {
        return Err((StatusCode::OK, "已取消".to_string()));
    }

    let response = result.map_err(err_status)?;

    // 递增人格卡片轮次计数器
    brain.persona.tick_card_turn();

    // ── URL 知识抓取入库（fire-and-forget）──
    {
        let memory = brain.memory.clone();
        let msg_for_kb = message.clone();
        tokio::spawn(async move {
            if let Some(url) = crate::network::url_fetcher::extract_first_url(&msg_for_kb) {
                tracing::info!("[Remote] 检测到用户分享链接，开始抓取: {}", url);
                match crate::network::url_fetcher::fetch_page(&url).await {
                    Ok(page) => {
                        let tags = vec!["user_link".to_string()];
                        if let Err(e) = memory
                            .add_knowledge_document(&page.title, &page.text, tags, "user_link", Some(-1))
                            .await
                        {
                            tracing::warn!("[Remote] 链接入库失败: {}", e);
                        }
                    }
                    Err(e) => tracing::warn!("[Remote] 抓取链接 {} 失败: {}", url, e),
                }
            }
        });
    }

    // ── 旁观记忆（direct 渠道，fire-and-forget）──
    if channel_str == "direct" {
        let speaker_id = char_id.clone();
        let user_msg = message.trim().to_string();
        let agent_reply = response.text.trim().to_string();
        let channel_clone = channel_str.clone();
        let base_importance = response.importance_user.max(response.importance_ai);
        let observer_importance = (base_importance * 0.6).clamp(0.05, 0.85);

        let observers: Vec<_> = {
            let chars = state.app_state.characters.read();
            chars
                .iter()
                .filter(|(id, _)| *id != &speaker_id)
                .filter(|(_, inst)| *inst.online.read())
                .map(|(id, inst)| {
                    (
                        id.clone(),
                        inst.brain.memory.clone(),
                        inst.name.clone(),
                    )
                })
                .collect()
        };

        if !observers.is_empty() {
            tokio::spawn(async move {
                for (other_id, observer_memory, _observer_name) in observers {
                    let user_prefix = cross_character::build_speaker_prefix("user", &speaker_id, &other_id);
                    let user_observation = format!("{} {}", user_prefix, user_msg);
                    let user_meta = serde_json::json!({
                        "channel": channel_clone,
                        "speaker": "user",
                        "listener": speaker_id,
                        "perspective": "observer",
                        "knowledge_source": "observed",
                        "observer_id": other_id,
                    });
                    let _ = observer_memory
                        .add_memory_with_metadata(
                            &user_observation,
                            MemoryType::CasualConversation,
                            observer_importance,
                            vec!["dialogue".to_string(), "observer".to_string(), "overheard".to_string()],
                            user_meta,
                        )
                        .await;

                    let agent_prefix = cross_character::build_speaker_prefix(&speaker_id, "user", &other_id);
                    let agent_observation = format!("{} {}", agent_prefix, agent_reply);
                    let agent_meta = serde_json::json!({
                        "channel": channel_clone,
                        "speaker": speaker_id,
                        "listener": "user",
                        "perspective": "observer",
                        "knowledge_source": "observed",
                        "observer_id": other_id,
                    });
                    let _ = observer_memory
                        .add_memory_with_metadata(
                            &agent_observation,
                            MemoryType::CasualConversation,
                            observer_importance,
                            vec!["dialogue".to_string(), "observer".to_string(), "overheard".to_string()],
                            agent_meta,
                        )
                        .await;
                }
            });
        }
    }

    // 语音回复：与桌面同一路径合成音频 —— 手机端据此渲染语音气泡，并把音频回写到
    // 该轮 assistant 消息的 metadata，下次拉历史时气泡仍然可播。
    let (voice_audio_path, voice_duration) = if response.voice_message {
        crate::commands::chat::synthesize_voice_message(&brain, &response.text, &char_id, false).await
    } else {
        (None, None)
    };

    Ok(Json(serde_json::json!({
        "reply": response.text,
        "character_id": char_id,
        "sticker": response.sticker,
        "motion": response.motion,
        "expression": response.expression,
        "expression_duration_ms": response.expression_duration_ms,
        "emotion_score": response.emotion_score,
        "user_emotion": response.user_emotion,
        "response_mode": response.response_mode,
        "voice_message": response.voice_message,
        "voice_audio_path": voice_audio_path,
        "voice_duration": voice_duration,
    })))
}

/// 语音转文字（手机端 ASR）
///
/// 接收 base64 编码的小端 f32 PCM（16kHz 单声道），委托给后端 ASR 识别并返回文本。
async fn asr_handler(
    State(state): State<RemoteAppState>,
    Json(req): Json<AsrRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    use base64::Engine;
    if req.samples_b64.len() > 10_240_000 {
        return Err((StatusCode::BAD_REQUEST, "音频超过最大时长".into()));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(req.samples_b64.trim())
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("base64 解码失败: {e}")))?;
    if bytes.len() % 4 != 0 {
        return Err((
            StatusCode::BAD_REQUEST,
            "音频数据长度不是 4 的倍数（f32 PCM）".to_string(),
        ));
    }
    let samples: Vec<f32> = bytes
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    if samples.is_empty() || samples.iter().any(|s| !s.is_finite()) {
        return Err((StatusCode::BAD_REQUEST, "音频为空".to_string()));
    }
    let text = state
        .app_state
        .asr
        .transcribe(&samples)
        .await
        .map_err(err_status)?;
    Ok(Json(serde_json::json!({ "text": text })))
}

/// 发送图片消息（手机端发图）
///
/// 接收图片并保存副本，经共享识图路由完整分析后走普通角色对话链。
/// 返回主对话生成的 `reply`、完整 `description` 与 `image_path`。
async fn image_chat_handler(
    State(state): State<RemoteAppState>,
    Path(char_id): Path<String>,
    Json(req): Json<ImageChatRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let char_id = req
        .character_id
        .clone()
        .unwrap_or_else(|| char_id.clone());
    let channel_str = if req.channel.is_empty() {
        "wechat".to_string()
    } else {
        req.channel.clone()
    };

    if !main_api_configured(&state.app_state) {
        return Err((StatusCode::SERVICE_UNAVAILABLE, "主 LLM API 未配置".to_string()));
    }
    if !state
        .app_state
        .config
        .read()
        .get_typed::<bool>("ai.enable_vision", false)
    {
        return Err((StatusCode::SERVICE_UNAVAILABLE, "图片输入功能未启用（ai.enable_vision）".to_string()));
    }

    // 解析 data URL：`data:<mime>;base64,<data>`，也兼容纯 base64
    let image_data = req.image_data.trim().to_string();
    let (mime, raw_b64) = if let Some(rest) = image_data.strip_prefix("data:") {
        let comma = rest.find(',').ok_or((
            StatusCode::BAD_REQUEST,
            "无效的 data URL（缺少逗号分隔）".to_string(),
        ))?;
        let header = &rest[..comma];
        let mime = header
            .split(';')
            .next()
            .unwrap_or("image/png")
            .to_string();
        (mime, rest[comma + 1..].to_string())
    } else {
        // 无 data URL 前缀：按字节嗅探 MIME
        let raw = base64::engine::general_purpose::STANDARD
            .decode(image_data.trim())
            .map_err(|e| (StatusCode::BAD_REQUEST, format!("base64 解码失败: {e}")))?;
        let mime = crate::commands::config::detect_image_mime(&raw).to_string();
        drop(raw);
        (mime, image_data.trim().to_string())
    };

    let bytes = base64::engine::general_purpose::STANDARD
        .decode(raw_b64.as_bytes())
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("base64 解码失败: {e}")))?;
    if bytes.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "图片数据为空".to_string()));
    }

    // 保存副本到用户数据目录 images/（阻塞操作移入 spawn_blocking）
    let (rel_path, b64) = tokio::task::spawn_blocking(move || -> Result<(String, String), String> {
        let data_dir = crate::utils::path::get_user_data_dir();
        let images_dir = data_dir.join("images");
        crate::utils::path::ensure_dir(&images_dir)
            .map_err(|e| format!("创建图片目录失败: {}", e))?;
        let saved_name = format!("{}.png", uuid::Uuid::new_v4());
        let saved_path = images_dir.join(&saved_name);
        std::fs::write(&saved_path, &bytes).map_err(|e| format!("保存图片失败: {}", e))?;
        let rel_path = format!("images/{}", saved_name);
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        Ok((rel_path, b64))
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("图片处理任务失败: {}", e)))?
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("图片处理失败: {}", e)))?;

    let data_url = format!("data:{};base64,{}", mime, b64);
    let now_ts = chrono::Local::now().timestamp_millis() as f64 / 1000.0;

    let app = APP_HANDLE.get().ok_or_else(|| (StatusCode::SERVICE_UNAVAILABLE, "应用尚未初始化".to_string()))?;
    let image_detail = state.app_state.config.read().get_typed::<String>("ai.image_detail", "auto".into());
    let image = MessageImage { media_type: mime, data: b64, url: None, detail: Some(image_detail) };
    let result = crate::commands::chat::respond_to_image(&state.app_state, app, &char_id, &channel_str,
        image, "📷 [图片]", Some(&rel_path), "remote_image").await.map_err(err_status)?;
    let description = result.description;
    let reply = result.reply;

    // 图片描述写入记忆系统（fire-and-forget）
    {
        let memory = state
            .app_state
            .get_character(Some(&char_id))
            .ok()
            .map(|inst| inst.brain.memory.clone());
        if let Some(memory_mgr) = memory {
            let char_id_for_mem = char_id.clone();
            let description_for_memory = if description.is_empty() {
                reply.clone()
            } else {
                description.clone()
            };
            let rel = rel_path.clone();
            let channel_clone = channel_str.clone();
            tokio::spawn(async move {
                let init_meta = serde_json::json!({
                    "channel": channel_clone,
                    "speaker": "user",
                    "listener": char_id_for_mem,
                    "perspective": "speaker",
                    "knowledge_source": "direct",
                });
                match memory_mgr
                    .add_memory_with_metadata(
                        &description_for_memory,
                        MemoryType::ShortTerm,
                        0.4,
                        vec![
                            "image".to_string(),
                            "shared_memory".to_string(),
                            "user".to_string(),
                            "assistant".to_string(),
                        ],
                        init_meta,
                    )
                    .await
                {
                    Ok(item) => {
                        let _ = memory_mgr.patch_memory_metadata(
                            &item.id,
                            serde_json::json!({
                                "kind": "image",
                                "image_path": rel,
                                "source": "chat",
                                "role": "user",
                                "memory_type": "short_term",
                                "semantic_type": "shared_memory",
                            }),
                        );
                    }
                    Err(e) => {
                        tracing::warn!("[remote image] 图片记忆写入失败: {}", e);
                    }
                }
            });
        }
    }

    Ok(Json(serde_json::json!({
        "reply": reply,
        "description": description,
        "image_path": rel_path,
        "data_url": data_url,
        "timestamp": now_ts,
        "character_id": char_id,
    })))
}

/// 获取完整配置
async fn get_config(
    State(state): State<RemoteAppState>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let config = state.app_state.config.read();
    let all = config.get_all();
    Ok(Json(serde_json::to_value(&all).map_err(err_status)?))
}

// ── 笔记 API ─────────────────────────────────────────────────

/// 笔记创建请求
#[derive(Deserialize)]
pub struct NoteWriteRequest {
    pub title: String,
    #[serde(default)]
    pub blocks: serde_json::Value,
    #[serde(default)]
    pub layout: Option<String>,
    #[serde(default)]
    pub palette: Option<String>,
    /// 自定义 CSS（与 palette 互斥，有值时以它为唯一主题来源）
    #[serde(default)]
    pub custom_css: Option<String>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub cover: Option<serde_json::Value>,
}

/// 列出手机端笔记摘要。
async fn list_notes(
    State(_state): State<RemoteAppState>,
    Path(char_id): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let summaries = crate::notebook::storage::list(&char_id).map_err(err_status)?;
    Ok(Json(serde_json::json!({ "notes": summaries })))
}

/// 读取笔记详情
async fn get_note(
    State(_state): State<RemoteAppState>,
    Path((char_id, note_id)): Path<(String, String)>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let note = crate::notebook::storage::load(&char_id, &note_id).map_err(err_status)?;
    Ok(Json(serde_json::to_value(&note).map_err(err_status)?))
}

/// 渲染笔记为完整 HTML 页面
async fn get_note_html(
    State(_state): State<RemoteAppState>,
    Path((char_id, note_id)): Path<(String, String)>,
) -> Response {
    let note = match crate::notebook::storage::load(&char_id, &note_id) {
        Ok(n) => n,
        Err(e) => {
            return Response::builder()
                .status(StatusCode::NOT_FOUND)
                .body(Body::from(format!("note not found: {}", e)))
                .unwrap();
        }
    };
    let html = crate::notebook::renderer::render_html(&note);
    Response::builder()
        .header("Content-Type", "text/html; charset=utf-8")
        .body(Body::from(html))
        .unwrap()
}

/// 创建笔记
async fn create_note(
    State(_state): State<RemoteAppState>,
    Path(char_id): Path<String>,
    Json(req): Json<NoteWriteRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    use crate::tools::builtin::notebook_tools::{parse_blocks, parse_cover, parse_layout, parse_palette};
    let title = req.title.trim().to_string();
    if title.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "标题不能为空".to_string()));
    }
    let blocks = parse_blocks(&req.blocks).map_err(err_status)?;
    if blocks.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "内容块不能为空".to_string()));
    }
    let now = chrono::Local::now().timestamp() as f64;
    let note = crate::notebook::NoteBook {
        id: crate::notebook::NoteBook::generate_id(),
        title: title.clone(),
        char_id: char_id.clone(),
        created_at: now,
        updated_at: now,
        tags: req.tags.unwrap_or_default(),
        layout: req.layout.as_deref().map(parse_layout).unwrap_or_default(),
        palette: req.palette.as_deref().map(parse_palette).unwrap_or_default(),
        // 空白串等同未提供，避免空CSS 被当成自定义主题
        custom_css: req
            .custom_css
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(str::to_string),
        cover: match req.cover {
            Some(c) if !c.is_null() => parse_cover(&c).map_err(err_status)?,
            _ => None,
        },
        blocks,
    };
    let note_id = note.id.clone();
    crate::notebook::storage::save(&note).map_err(err_status)?;
    Ok(Json(serde_json::json!({ "note_id": note_id, "char_id": char_id, "title": title })))
}

/// 更新笔记
async fn update_note(
    State(_state): State<RemoteAppState>,
    Path((char_id, note_id)): Path<(String, String)>,
    Json(req): Json<NoteWriteRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    use crate::tools::builtin::notebook_tools::{parse_blocks, parse_cover, parse_layout, parse_palette};
    let mut note = crate::notebook::storage::load(&char_id, &note_id).map_err(err_status)?;
    let t = req.title.trim().to_string();
    if t.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "标题不能为空".to_string()));
    }
    note.title = t;
    if let Some(l) = req.layout {
        note.layout = parse_layout(&l);
    }
    if let Some(p) = req.palette {
        note.palette = parse_palette(&p);
    }
    if let Some(tags) = req.tags {
        note.tags = tags;
    }
    if let Some(c) = req.cover {
        note.cover = parse_cover(&c).map_err(err_status)?;
    }
    if !req.blocks.is_null() {
        let blocks = parse_blocks(&req.blocks).map_err(err_status)?;
        if blocks.is_empty() {
            return Err((StatusCode::BAD_REQUEST, "内容块不能为空".to_string()));
        }
        note.blocks = blocks;
    }
    note.updated_at = chrono::Local::now().timestamp() as f64;
    crate::notebook::storage::save(&note).map_err(err_status)?;
    Ok(Json(serde_json::json!({ "note_id": note_id, "char_id": char_id, "title": note.title })))
}

/// 删除笔记
async fn delete_note(
    State(state): State<RemoteAppState>,
    Path((char_id, note_id)): Path<(String, String)>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    // 清理知识库关联条目（与 commands/notebook.rs 保持一致）
    if let Ok(inst) = state.app_state.get_character(Some(&char_id)) {
        let memory = inst.brain.memory.clone();
        let ref_path = crate::notebook::storage::note_memory_ref_path(&char_id, &note_id);
        if let Ok(memory_id) = std::fs::read_to_string(&ref_path) {
            let memory_id = memory_id.trim();
            if !memory_id.is_empty() {
                if let Err(e) = memory.delete_knowledge_document(memory_id).await {
                    tracing::warn!("[Remote] 删除笔记 {} 的知识库条目失败: {}", note_id, e);
                }
            }
        }
    }
    crate::notebook::storage::delete(&char_id, &note_id).map_err(err_status)?;
    Ok(Json(serde_json::json!({ "deleted": true, "note_id": note_id })))
}

// ── 待办 API ─────────────────────────────────────────────────

/// 待办写入请求
#[derive(Deserialize)]
pub struct TodoWriteRequest {
    #[serde(default)]
    pub agreement: Option<crate::memory::ongoing_tasks::AgreementRef>,
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub priority: Option<u32>,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub event_time: Option<String>,
}

async fn list_todos(
    State(_state): State<RemoteAppState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let include_completed = q.get("include_completed").map(|v| v == "true").unwrap_or(false);
    let items = crate::tools::builtin::todo_tools::list_todo_items(include_completed, None);
    Ok(Json(serde_json::json!({ "items": items, "total": items.len() })))
}

/// 远程 HTTP API 没有角色上下文，待办的 `character_id` 一律传空串。
///
/// 空串在 `todo_tools` 中的语义是「无归属操作」：`todo:changed` /
/// `scheduler:changed` 事件仍会广播，但前端据 `character_id` 为空判定为
/// UI/远程操作而不弹 toast，避免在两只桌宠上各弹一条。
const REMOTE_NO_CHAR: &str = "";

async fn add_todo(
    State(_state): State<RemoteAppState>,
    Json(req): Json<TodoWriteRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let item = crate::tools::builtin::todo_tools::add_todo_item_with_agreement(
        &req.title,
        req.description.as_deref().unwrap_or(""),
        req.priority.unwrap_or(1),
        req.due_date.as_deref(),
        req.event_time.as_deref(),
        REMOTE_NO_CHAR,
        req.agreement,
    ).map_err(err_status)?;
    Ok(Json(serde_json::json!({ "item": item })))
}

/// 待办更新请求（全部可选，仅更新提供字段）
#[derive(Deserialize)]
pub struct TodoUpdateRequest {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub priority: Option<u32>,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub event_time: Option<String>,
}

async fn update_todo(
    State(_state): State<RemoteAppState>,
    Path(id): Path<String>,
    Json(req): Json<TodoUpdateRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let item = crate::tools::builtin::todo_tools::update_todo_item(
        &id,
        req.title.as_deref(),
        req.description.as_deref(),
        req.priority,
        req.due_date.as_deref(),
        req.event_time.as_deref(),
        REMOTE_NO_CHAR,
    )
    .map_err(err_status)?;
    Ok(Json(serde_json::json!({ "item": item })))
}

async fn complete_todo(
    State(_state): State<RemoteAppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let item = crate::tools::builtin::todo_tools::complete_todo_item(&id, REMOTE_NO_CHAR)
        .map_err(err_status)?;
    Ok(Json(serde_json::json!({ "item": item })))
}

async fn delete_todo(
    State(_state): State<RemoteAppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    if crate::tools::builtin::todo_tools::delete_todo_item(&id, REMOTE_NO_CHAR) {
        Ok(Json(serde_json::json!({ "deleted": true })))
    } else {
        Err((StatusCode::NOT_FOUND, "待办不存在".to_string()))
    }
}

// ── 定时任务 API ─────────────────────────────────────────────

/// 定时提醒创建请求
#[derive(Deserialize)]
pub struct TaskWriteRequest {
    pub message: String,
    pub scheduled_time: Option<f64>,
    pub repeat_interval: Option<u64>,
    pub daily_start: Option<String>,
}

async fn list_tasks(
    State(state): State<RemoteAppState>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let tasks = state.app_state.scheduler.list_tasks();
    Ok(Json(serde_json::json!({ "tasks": tasks, "total": tasks.len() })))
}

async fn add_task(
    State(state): State<RemoteAppState>,
    Json(req): Json<TaskWriteRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    use crate::brain::scheduler::{now_ts_public, ScheduledTask};
    let bad_request = |message: &str| (StatusCode::BAD_REQUEST, message.to_owned());
    let message = req.message.trim();
    if message.is_empty() || message.chars().count() > crate::brain::scheduler::MAX_REMINDER_MESSAGE_CHARS {
        return Err(bad_request("请填写有效的提醒内容。"));
    }
    let task = if let Some(start) = req.daily_start {
        if req.scheduled_time.is_some() || req.repeat_interval.is_some() {
            return Err(bad_request("每日提醒只能使用电脑本地时间。"));
        }
        ScheduledTask::new_daily_reminder(message, &start, 0, now_ts_public())
            .map_err(|error| (StatusCode::BAD_REQUEST, error))?
    } else {
        let time = req.scheduled_time.filter(|time| time.is_finite())
            .ok_or_else(|| bad_request("请填写有效的提醒时间。"))?;
        let mut task = ScheduledTask::new_reminder(message, time);
        task.repeat_interval = req.repeat_interval;
        task
    };
    let id = state.app_state.scheduler.insert_reminder_checked(task)
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error))?;
    Ok(Json(serde_json::json!({ "id": id })))
}

async fn cancel_task(
    State(state): State<RemoteAppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let ok = state.app_state.scheduler.cancel_task(&id);
    Ok(Json(serde_json::json!({ "cancelled": ok })))
}

async fn pause_task(
    State(state): State<RemoteAppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let ok = state.app_state.scheduler.pause_task(&id);
    Ok(Json(serde_json::json!({ "paused": ok })))
}

async fn resume_task(
    State(state): State<RemoteAppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let ok = state.app_state.scheduler.resume_task(&id);
    Ok(Json(serde_json::json!({ "resumed": ok })))
}

// ── 用户画像 API ─────────────────────────────────────────────

/// 事实写入请求
#[derive(Deserialize)]
pub struct FactWriteRequest {
    pub content: String,
    #[serde(default)]
    pub pinned: Option<bool>,
}

/// 获取用户画像
async fn get_profile(
    State(state): State<RemoteAppState>,
    Path(char_id): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let characters = state.app_state.characters.read();
    let instance = characters
        .get(&char_id)
        .ok_or((StatusCode::NOT_FOUND, format!("角色不存在: {char_id}")))?;
    let chat_chain = instance
        .brain
        .chat_chain
        .as_ref()
        .ok_or((StatusCode::INTERNAL_SERVER_ERROR, "ChatChain 未初始化".to_string()))?;
    let store = &chat_chain.user_facts;
    let (basic_data, custom_facts) = store.get_all_facts();
    let recent_state = store.get_recent_state();
    let ordered_types = [
        crate::memory::user_facts::UserFactType::Name,
        crate::memory::user_facts::UserFactType::Age,
        crate::memory::user_facts::UserFactType::Gender,
        crate::memory::user_facts::UserFactType::Occupation,
        crate::memory::user_facts::UserFactType::Location,
        crate::memory::user_facts::UserFactType::Birthday,
        crate::memory::user_facts::UserFactType::SleepSchedule,
        crate::memory::user_facts::UserFactType::FavoriteWebsite,
        crate::memory::user_facts::UserFactType::FavoriteGame,
        crate::memory::user_facts::UserFactType::Hobby,
    ];
    let basic_facts: Vec<serde_json::Value> = ordered_types
        .iter()
        .filter_map(|t| basic_data.get(t).map(|f| fact_to_json(f, t.label_zh())))
        .collect();
    let custom_views: Vec<serde_json::Value> = custom_facts
        .iter()
        .map(|f| fact_to_json(f, crate::memory::user_facts::UserFactType::Custom.label_zh()))
        .collect();
    Ok(Json(serde_json::json!({
        "basic_facts": basic_facts,
        "recent_state": recent_state,
        "custom_facts": custom_views,
    })))
}

fn fact_to_json(f: &crate::memory::user_facts::UserFact, label: &str) -> serde_json::Value {
    serde_json::json!({
        "fact_type": f.fact_type.as_str(),
        "label": label,
        "content": f.content,
        "confidence": f.confidence,
        "timestamp": f.timestamp,
        "is_pinned": f.is_pinned,
        "is_manual": f.reasoning.as_deref() == Some("manual_edit"),
    })
}

/// 获取支持的事实类型
async fn get_profile_types() -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let types = [
        crate::memory::user_facts::UserFactType::Name,
        crate::memory::user_facts::UserFactType::Age,
        crate::memory::user_facts::UserFactType::Gender,
        crate::memory::user_facts::UserFactType::Occupation,
        crate::memory::user_facts::UserFactType::Location,
        crate::memory::user_facts::UserFactType::Birthday,
        crate::memory::user_facts::UserFactType::SleepSchedule,
        crate::memory::user_facts::UserFactType::FavoriteWebsite,
        crate::memory::user_facts::UserFactType::FavoriteGame,
        crate::memory::user_facts::UserFactType::Hobby,
        crate::memory::user_facts::UserFactType::Custom,
    ];
    let list: Vec<serde_json::Value> = types
        .iter()
        .map(|t| serde_json::json!({ "value": t.as_str(), "label": t.label_zh() }))
        .collect();
    Ok(Json(serde_json::json!({ "types": list })))
}

/// 设置事实
async fn set_fact(
    State(state): State<RemoteAppState>,
    Path((char_id, fact_type)): Path<(String, String)>,
    Json(req): Json<FactWriteRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let fact_type = crate::memory::user_facts::UserFactType::from_str(&fact_type)
        .ok_or((StatusCode::BAD_REQUEST, format!("未知的事实类型")))?;
    let characters = state.app_state.characters.read();
    let instance = characters
        .get(&char_id)
        .ok_or((StatusCode::NOT_FOUND, format!("角色不存在: {char_id}")))?;
    let chat_chain = instance
        .brain
        .chat_chain
        .as_ref()
        .ok_or((StatusCode::INTERNAL_SERVER_ERROR, "ChatChain 未初始化".to_string()))?;
    chat_chain
        .user_facts
        .set_fact(fact_type, &req.content, req.pinned.unwrap_or(false))
        .map_err(err_status)?;
    Ok(Json(serde_json::json!({ "ok": true })))
}

/// 锁定/解锁事实
async fn pin_fact(
    State(state): State<RemoteAppState>,
    Path((char_id, fact_type)): Path<(String, String)>,
    Json(req): Json<FactWriteRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let fact_type = crate::memory::user_facts::UserFactType::from_str(&fact_type)
        .ok_or((StatusCode::BAD_REQUEST, "未知的事实类型".to_string()))?;
    let pinned = req.pinned.unwrap_or(false);
    let characters = state.app_state.characters.read();
    let instance = characters
        .get(&char_id)
        .ok_or((StatusCode::NOT_FOUND, format!("角色不存在: {char_id}")))?;
    let chat_chain = instance
        .brain
        .chat_chain
        .as_ref()
        .ok_or((StatusCode::INTERNAL_SERVER_ERROR, "ChatChain 未初始化".to_string()))?;
    chat_chain
        .user_facts
        .set_pinned(fact_type, pinned)
        .map_err(err_status)?;
    Ok(Json(serde_json::json!({ "ok": true })))
}

/// 删除事实（可选 content 参数用于删除自定义事实中的特定条目）
async fn delete_fact(
    State(state): State<RemoteAppState>,
    Path((char_id, fact_type)): Path<(String, String)>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let fact_type = crate::memory::user_facts::UserFactType::from_str(&fact_type)
        .ok_or((StatusCode::BAD_REQUEST, "未知的事实类型".to_string()))?;
    let content = q.get("content").cloned();
    let characters = state.app_state.characters.read();
    let instance = characters
        .get(&char_id)
        .ok_or((StatusCode::NOT_FOUND, format!("角色不存在: {char_id}")))?;
    let chat_chain = instance
        .brain
        .chat_chain
        .as_ref()
        .ok_or((StatusCode::INTERNAL_SERVER_ERROR, "ChatChain 未初始化".to_string()))?;
    chat_chain
        .user_facts
        .delete_fact(fact_type, content.as_deref())
        .map_err(err_status)?;
    Ok(Json(serde_json::json!({ "ok": true })))
}

// ── 通知 / 确认 API ──────────────────────────────────────────

/// 获取新通知（增量拉取）
#[derive(Deserialize)]
pub struct ToastQuery {
    pub since: Option<u64>,
}

async fn get_toasts(
    Query(q): Query<ToastQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let toasts = crate::remote::list_toasts(q.since.unwrap_or(0));
    Ok(Json(serde_json::json!({ "toasts": toasts })))
}

/// 获取全部 pending 确认（用户确认 toast）
async fn get_confirmations(
    State(state): State<RemoteAppState>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let pending = state.app_state.tool_system.confirmation.list_pending();
    Ok(Json(serde_json::json!({ "confirmations": pending })))
}

/// 解决确认请求
#[derive(Deserialize)]
pub struct ConfirmResolveRequest {
    pub action: String,
}

async fn resolve_confirmation(
    State(state): State<RemoteAppState>,
    Path(request_id): Path<u64>,
    Json(req): Json<ConfirmResolveRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    use crate::tools::confirmation::ConfirmationResponse;
    let response = match req.action.as_str() {
        "deny" => ConfirmationResponse::Deny,
        "allow_once" => ConfirmationResponse::AllowOnce,
        "allow_always" => ConfirmationResponse::AllowAlways,
        other => return Err((StatusCode::BAD_REQUEST, format!("无效的确认动作: {}", other))),
    };
    let resolved = state
        .app_state
        .tool_system
        .confirmation
        .resolve_request(request_id, response);
    Ok(Json(serde_json::json!({ "resolved": resolved })))
}

// ── 图集资源路由（供手机端桌宠渲染加载）────────────────────────

/// 提供桌宠图集资源文件
///
/// `path` 形如 `chibi/vivian-atlas.webp`。
/// - release：从加密 bundle 解密获取
/// - dev：从资源目录（public/）读取
async fn get_model_asset(Path(path): Path<String>) -> Response {
    // 防路径穿越
    if path.is_empty() || path.split('/').any(|s| s == "..") {
        return Response::builder()
            .status(StatusCode::BAD_REQUEST)
            .body(Body::from("invalid path"))
            .unwrap();
    }

    let content_type = crate::bundle_reader::content_type(&path);
    if let Some(file)=crate::character_packages::asset_path(&path) {
        return match tokio::fs::read(file).await {
            Ok(bytes)=>Response::builder().header("Content-Type",content_type).header("Cache-Control","no-cache").body(Body::from(bytes)).unwrap(),
            Err(_)=>Response::builder().status(StatusCode::NOT_FOUND).body(Body::from("character asset unavailable")).unwrap(),
        };
    }

    // Sprite/icon assets ship in frontendDist, including characters added after
    // the immutable encrypted bundle. Use the same embedded files as desktop.
    if (path.starts_with("chibi/") || path.starts_with("icons/")) && !path.contains('\\') {
        if let Some(asset) = APP_HANDLE.get().and_then(|app|app.asset_resolver().get(path.clone())) {
            return Response::builder().header("Content-Type", content_type).header("Cache-Control", "no-cache").body(Body::from(asset.bytes)).unwrap();
        }
    }


    // release：bundle 已初始化则从解密资源读取
    if crate::bundle_reader::is_initialized() {
        if let Some(bytes) = crate::bundle_reader::get(&path) {
            return Response::builder()
                .header("Content-Type", content_type)
                .header("Cache-Control", "no-cache")
                .body(Body::from(bytes))
                .unwrap();
        }
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::from("asset not found in bundle"))
            .unwrap();
    }

    // dev：从资源目录读取
    let base = crate::utils::path::get_resource_dir();
    let file = base.join(&path);
    if file.is_file() {
        match std::fs::read(&file) {
            Ok(bytes) => {
                return Response::builder()
                    .header("Content-Type", content_type)
                    .header("Cache-Control", "no-cache")
                    .body(Body::from(bytes))
                    .unwrap();
            }
            Err(e) => {
                return Response::builder()
                    .status(StatusCode::INTERNAL_SERVER_ERROR)
                    .body(Body::from(format!("read error: {}", e)))
                    .unwrap();
            }
        }
    }
    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .body(Body::from("asset not found"))
        .unwrap()
}

/// 读取用户数据目录 audio/ 下的语音文件（供聊天历史中的语音气泡播放）
///
/// 与图片路由同一套前缀白名单：只放行 `audio/<文件名>`，路径里不允许出现 `..`，
/// 手机端因此拿不到数据目录里的其它文件。
async fn get_user_audio(Path(path): Path<String>) -> Response {
    if !path.starts_with("audio/") || path.split('/').any(|s| s == "..") {
        return Response::builder()
            .status(StatusCode::BAD_REQUEST)
            .body(Body::from("invalid path"))
            .unwrap();
    }
    let base = crate::utils::path::get_user_data_dir();
    let file = base.join(&path);
    if !file.is_file() {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::from("audio not found"))
            .unwrap();
    }
    let content_type = crate::bundle_reader::content_type(&path);
    match std::fs::read(&file) {
        Ok(bytes) => Response::builder()
            .header("Content-Type", content_type)
            .header("Cache-Control", "private, max-age=86400")
            .body(Body::from(bytes))
            .unwrap(),
        Err(e) => Response::builder()
            .status(StatusCode::INTERNAL_SERVER_ERROR)
            .body(Body::from(format!("read error: {}", e)))
            .unwrap(),
    }
}

/// 读取用户数据目录 images/ 下的图片（供聊天历史中的图片气泡展示）
async fn get_user_image(Path(path): Path<String>) -> Response {
    // 仅允许 images/ 前缀，防路径穿越
    if !path.starts_with("images/") || path.split('/').any(|s| s == "..") {
        return Response::builder()
            .status(StatusCode::BAD_REQUEST)
            .body(Body::from("invalid path"))
            .unwrap();
    }
    let base = crate::utils::path::get_user_data_dir();
    let file = base.join(&path);
    if !file.is_file() {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::from("image not found"))
            .unwrap();
    }
    match std::fs::read(&file) {
        Ok(bytes) => {
            let mime = crate::commands::config::detect_image_mime(&bytes);
            Response::builder()
                .header("Content-Type", mime)
                .header("Cache-Control", "no-cache")
                .body(Body::from(bytes))
                .unwrap()
        }
        Err(e) => Response::builder()
            .status(StatusCode::INTERNAL_SERVER_ERROR)
            .body(Body::from(format!("read error: {}", e)))
            .unwrap(),
    }
}

// ── 启动服务器 ────────────────────────────────────────────────

// ── 工作智能体端点（手机端使用工作智能体） ──────────────────

/// 列出工作会话。
async fn list_work_sessions(
    State(state): State<RemoteAppState>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    use crate::commands::coding_agent::CODING_AGENT;
    let mut sessions = CODING_AGENT.list_sessions();
    sessions.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
    let arr: Vec<serde_json::Value> = sessions
        .iter()
        .map(|s| {
            serde_json::json!({
                "session_id": s.session_id,
                "char_id": s.char_id,
                "title": s.title,
                "mode": s.mode,
                "status": s.status,
                "working_directory": s.working_directory,
                "updated_at": s.updated_at,
                "message_count": s.message_count(),
                "pending_question": crate::brain::work_question::global_work_question_registry().pending_for(&s.session_id),
            })
        })
        .collect();
    Ok(Json(serde_json::json!({ "sessions": arr, "attention": crate::commands::work_task::attention(&state.app_state) })))
}

/// 手机端只展示工具意图，不把文件正文、完整结果等大字段同步过去。
///
/// 保留定位与筛选所需的白名单键，字符串截断到 160 字符；`arguments` 可能是
/// 单个对象（tool_result），也可能是整批调用数组（tool_use），两种形状都兼容。
fn compact_argument_value(value: &serde_json::Value) -> Option<serde_json::Value> {
    const LIGHT_KEYS: &[&str] = &[
        "path", "file_path", "file", "target", "directory", "dir", "pattern", "query",
        "glob", "keyword", "q", "command", "script", "cmd", "url", "start_line", "end_line",
        "offset", "limit", "title",
    ];
    let object = value.as_object()?;
    let mut compacted = serde_json::Map::new();
    for (key, item) in object {
        if !LIGHT_KEYS.contains(&key.as_str()) {
            continue;
        }
        match item {
            serde_json::Value::String(text) => {
                let shortened: String = text.chars().take(160).collect();
                compacted.insert(key.clone(), serde_json::Value::String(shortened));
            }
            serde_json::Value::Number(_) | serde_json::Value::Bool(_) => {
                compacted.insert(key.clone(), item.clone());
            }
            _ => {}
        }
    }
    (!compacted.is_empty()).then_some(serde_json::Value::Object(compacted))
}

fn compact_tool_arguments(value: &Option<serde_json::Value>) -> Option<serde_json::Value> {
    let value = value.as_ref()?;
    if let Some(batch) = value.as_array() {
        let compacted: Vec<serde_json::Value> = batch
            .iter()
            .filter_map(|call| {
                let object = call.as_object()?;
                let id = object.get("id")?.clone();
                let name = object.get("name")?.clone();
                let arguments = object.get("arguments").and_then(compact_argument_value);
                Some(serde_json::json!({ "id": id, "name": name, "arguments": arguments }))
            })
            .collect();
        return (!compacted.is_empty()).then_some(serde_json::Value::Array(compacted));
    }
    compact_argument_value(value)
}

/// 查询单个工作会话（含最近消息）。
#[derive(Deserialize)]
struct WorkUpdateQuery { cursor: Option<String> }

async fn get_work_session(State(state): State<RemoteAppState>, Path(id): Path<String>, Query(query): Query<WorkUpdateQuery>)
    -> Result<Json<crate::brain::work_session_view::Update<serde_json::Value>>, (StatusCode, String)> {
    let confirmation = state.app_state.tool_system.confirmation.clone();
    tokio::task::spawn_blocking(move || crate::commands::coding_agent::CODING_AGENT.session_update(
        &id, query.cursor.as_deref(), Some(100), &confirmation, |m| serde_json::json!({
            "role":m.role,"content":m.content,"tool_name":m.tool_name,
            "tool_arguments":compact_tool_arguments(&m.tool_arguments),"tool_call_id":m.tool_call_id,
            "tool_success":m.tool_success,"timestamp":m.timestamp,
        }))).await.map_err(err_status)?.map_err(err_status)?.map(Json)
        .ok_or((StatusCode::NOT_FOUND, "会话不存在".into()))
}

fn require_work_share(session: &str, headers: &HeaderMap) -> Result<(), (StatusCode, String)> {
    let code = headers.get(header::AUTHORIZATION).and_then(|header| header.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer ")).unwrap_or_default();
    if !crate::brain::work_artifacts::valid_share_code(session, code) {
        return Err((StatusCode::UNAUTHORIZED, "请填写桌面工作台提供的本会话下载码".into()));
    }
    if !crate::commands::coding_agent::CODING_AGENT.has_session(session) {
        return Err((StatusCode::NOT_FOUND, "会话不存在".into()));
    }
    Ok(())
}

async fn get_work_artifact(Path((session, artifact)): Path<(String, String)>, headers: HeaderMap)
    -> Result<Response, (StatusCode, String)> {
    require_work_share(&session, &headers)?;
    let (metadata, bytes) = tokio::task::spawn_blocking(move || crate::brain::work_artifacts::read(&session, &artifact))
        .await.map_err(err_status)?.map_err(err_status)?.ok_or((StatusCode::NOT_FOUND, "交付物不存在".into()))?;
    Response::builder().header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_DISPOSITION, format!("attachment; filename*=UTF-8''{}", urlencoding::encode(&metadata.name)))
        .header(header::CACHE_CONTROL, "no-store").header("X-Content-Type-Options", "nosniff")
        .body(Body::from(bytes)).map_err(err_status)
}

#[tokio::test]
async fn work_harness_remote_download_requires_the_session_code_and_returns_the_delivered_version() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("deliverable.txt");
    std::fs::write(&source, b"delivered version").unwrap();
    let sid = crate::commands::coding_agent::CODING_AGENT.create_session("remote-fixture", dir.path().to_str().unwrap(), "standard").session_id;
    let artifact = crate::brain::work_artifacts::capture(&sid, &[dir.path().to_string_lossy().into_owned()], &source, "", 100).unwrap();
    std::fs::write(&source, b"changed afterward").unwrap();
    let router = Router::new().route("/work/:session/artifacts/:artifact", get(get_work_artifact));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/work/{sid}/artifacts/{}",listener.local_addr().unwrap(),artifact.id);
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap(); });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    assert_eq!(client.get(&url).send().await.unwrap().status(), StatusCode::UNAUTHORIZED);
    let wrong = crate::brain::work_artifacts::share_code("another session");
    assert_eq!(client.get(&url).bearer_auth(wrong).send().await.unwrap().status(), StatusCode::UNAUTHORIZED);
    let code = crate::brain::work_artifacts::share_code(&sid);
    let response = client.get(url).bearer_auth(code).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers().get(header::CACHE_CONTROL).unwrap(), "no-store");
    assert_eq!(&response.bytes().await.unwrap()[..], b"delivered version");
    server.abort();
    crate::commands::coding_agent::CODING_AGENT.delete_session(&sid);
}

/// 向工作会话发送消息（手机端驱动工作智能体）。
#[derive(Deserialize)]
pub struct WorkMessageRequest {
    pub message: String,
}

#[derive(Deserialize)]
pub struct NewWorkSessionRequest {
    pub character_id: String,
    #[serde(default)]
    pub working_directory: String,
    #[serde(default)]
    pub isolated: bool,
}

async fn create_work_session(
    State(state): State<RemoteAppState>,
    Json(req): Json<NewWorkSessionRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    use crate::commands::coding_agent::create_work_session as create_session;
    state.app_state.get_character(Some(&req.character_id)).map_err(err_status)?;
    let config = state.app_state.config.read().get_all();
    let directory = crate::utils::workspace::resolve_workspace(
        &req.working_directory, config.default_workspace.as_deref(),
    ).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let isolation = if req.isolated {
        let source = directory.clone();
        Some(tokio::task::spawn_blocking(move || crate::brain::work_workspace::Isolation::create(&source)).await
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
            .map_err(|error| (StatusCode::BAD_REQUEST, error))?)
    } else { None };
    let session = create_session(&req.character_id, &directory, "standard", isolation, &config, None, None);
    Ok(Json(serde_json::json!({ "session_id": session.session_id })))
}

async fn stop_work_session(
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    use crate::commands::coding_agent::CODING_AGENT;
    if !CODING_AGENT.has_session(&id) {
        return Err((StatusCode::NOT_FOUND, "会话不存在".into()));
    }
    let canceled = CODING_AGENT.cancel(&id);
    Ok(Json(serde_json::json!({ "canceled": canceled })))
}

async fn resume_work_session(State(state): State<RemoteAppState>, Path(id): Path<String>)
    -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let app = APP_HANDLE.get().cloned().ok_or((StatusCode::SERVICE_UNAVAILABLE, "工作台尚未初始化".into()))?;
    let router = state.app_state.model_router.read().clone()
        .ok_or((StatusCode::SERVICE_UNAVAILABLE, "模型路由未初始化".into()))?;
    let max_rounds = state.app_state.config.read().get_all().tools.max_coding_rounds as usize;
    crate::commands::coding_agent::CODING_AGENT.resume(app, id, router, state.app_state.tool_system.clone(), max_rounds)
        .map_err(|error| (StatusCode::CONFLICT, error))?;
    Ok(Json(serde_json::json!({"resumed": true})))
}

#[derive(Deserialize)]
pub struct WorkAnswerRequest {
    pub question_id: u64,
    pub answer: crate::brain::work_question::WorkQuestionAnswer,
}

async fn answer_work_question(
    State(state): State<RemoteAppState>,
    Path(id): Path<String>,
    Json(req): Json<WorkAnswerRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let registry = crate::brain::work_question::global_work_question_registry();
    if !registry.owns_question(&id, req.question_id) {
        return Err((StatusCode::CONFLICT, "这个问题已失效，请刷新会话".into()));
    }
    let app = APP_HANDLE.get().cloned().ok_or((StatusCode::SERVICE_UNAVAILABLE, "工作台尚未初始化".into()))?;
    crate::commands::coding_agent::respond_work_question(app, &state.app_state, req.question_id, req.answer)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(serde_json::json!({ "answered": true })))
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum WorkJobAction {
    Resume,
    Accept { revision: u32 },
    Revise { revision: u32, note: String },
    Input { note: String },
}

async fn act_on_work_job(State(state): State<RemoteAppState>, Path((session, job)): Path<(String, String)>,
    Json(action): Json<WorkJobAction>) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    use crate::brain::work_jobs::WorkerContinuation;
    use crate::commands::work_task;
    let app = APP_HANDLE.get().cloned().ok_or((StatusCode::SERVICE_UNAVAILABLE, "工作台尚未初始化".into()))?;
    let resume = |continuation| work_task::continue_worker(app, &state.app_state, &session, &job, continuation);
    let result = match &action {
        WorkJobAction::Accept { revision } => work_task::accept_result(&state.app_state, &session, &job, *revision),
        WorkJobAction::Resume => resume(WorkerContinuation::Resume),
        WorkJobAction::Revise { revision, note } => resume(WorkerContinuation::Revise { revision: Some(*revision), note }),
        WorkJobAction::Input { note } => resume(WorkerContinuation::Input(note)),
    };
    result.map(Json).map_err(|error| (StatusCode::CONFLICT, error))
}

async fn send_work_message(
    State(state): State<RemoteAppState>,
    Path(id): Path<String>,
    Json(req): Json<WorkMessageRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    use crate::commands::coding_agent::CODING_AGENT;
    if req.message.trim().is_empty() {
        return Err((StatusCode::BAD_REQUEST, "消息不能为空".into()));
    }
    let Some(app) = APP_HANDLE.get().cloned() else {
        return Err((StatusCode::INTERNAL_SERVER_ERROR, "AppHandle 未注入".into()));
    };
    let router = state
        .app_state
        .model_router
        .read()
        .clone()
        .ok_or((StatusCode::SERVICE_UNAVAILABLE, "模型路由未初始化".to_string()))?;
    let tool_system = state.app_state.tool_system.clone();
    // 单轮 LLM↔工具 循环预算（与设置-工具-编程智能体最大轮次一致）
    let max_rounds = state.app_state.config.read().get_all().tools.max_coding_rounds as usize;
    match CODING_AGENT.send_message(app, id.clone(), router, tool_system, req.message, Vec::new(), Vec::new(), max_rounds, false, false) {
        Ok(()) => Ok(Json(serde_json::json!({ "session_id": id, "sent": true }))),
        Err(e) => Err((StatusCode::CONFLICT, e)),
    }
}

pub async fn start_server(app_state: Arc<AppState>, port: u16) {
    let state = RemoteAppState { app_state };
    let frontend_dir = get_frontend_dir();

    let app = Router::new()
        .route("/api/health", get(health_check))
        .route("/api/characters", get(list_characters))
        .route("/api/characters/:id/presence", get(get_presence))
        .route("/api/characters/:id/mood", get(get_mood))
        .route("/api/characters/:id/relationship", get(get_relationship))
        .route("/api/characters/:id/environment", get(get_environment))
        .route("/api/characters/:id/mind", get(get_mind))
        .route("/api/characters/:id/history", get(get_history))
        .route("/api/characters/:id/memories", get(get_memories))
        .route("/api/characters/:id/memory", get(get_memory_view))
        .route("/api/characters/:id/agreements", get(list_agreements).post(create_agreement))
        .route("/api/characters/:id/agreements/:agreement_id/state", post(set_agreement_state))
        .route("/api/characters/:id/memory/conversations/:conversation_id/summarize", post(summarize_memory_conversation))
        .route("/api/characters/:id/profile/discovery", get(get_discovery_profile).post(update_discovery_profile))
        .route("/api/characters/:id/stickers/:sticker_id/:version", get(get_memory_sticker))
        .route("/api/characters/:id/diary", get(get_diary))
        .route("/api/characters/:id/presence", post(set_presence))
        .route("/api/characters/:id/stop", post(stop_generation))
        .route("/api/chat", post(chat_handler))
        .route("/api/asr", post(asr_handler))
        .route("/api/characters/:id/chat/image", post(image_chat_handler))
        .route("/api/config", get(get_config))
        .route("/api/characters/:id/notes", get(list_notes))
        .route("/api/characters/:id/notes", post(create_note))
        .route("/api/characters/:id/notes/:note_id", get(get_note))
        .route("/api/characters/:id/notes/:note_id/html", get(get_note_html))
        .route("/api/characters/:id/notes/:note_id", axum::routing::put(update_note))
        .route("/api/characters/:id/notes/:note_id", axum::routing::delete(delete_note))
        .route("/api/todos", get(list_todos))
        .route("/api/todos", post(add_todo))
        .route("/api/todos/:id", axum::routing::put(update_todo))
        .route("/api/todos/:id", axum::routing::delete(delete_todo))
        .route("/api/todos/:id/complete", post(complete_todo))
        .route("/api/tasks", get(list_tasks))
        .route("/api/tasks", post(add_task))
        .route("/api/tasks/:id", axum::routing::delete(cancel_task))
        .route("/api/tasks/:id/pause", post(pause_task))
        .route("/api/tasks/:id/resume", post(resume_task))
        .route("/api/characters/:id/profile", get(get_profile))
        .route("/api/characters/:id/profile/types", get(get_profile_types))
        .route("/api/characters/:id/profile/:fact_type", axum::routing::put(set_fact))
        .route("/api/characters/:id/profile/:fact_type", axum::routing::delete(delete_fact))
        .route("/api/characters/:id/profile/:fact_type/pin", post(pin_fact))
        .route("/api/toasts", get(get_toasts))
        .route("/api/confirmations", get(get_confirmations))
        .route("/api/confirmations/:request_id", post(resolve_confirmation))
        .route("/api/work/sessions", get(list_work_sessions).post(create_work_session))
        .route("/api/work/sessions/:id", get(get_work_session))
        .route("/api/work/sessions/:id/artifacts/:artifact", get(get_work_artifact))
        .route("/api/work/sessions/:id/send", post(send_work_message))
        .route("/api/work/sessions/:id/stop", post(stop_work_session))
        .route("/api/work/sessions/:id/resume", post(resume_work_session))
        .route("/api/work/sessions/:id/answer", post(answer_work_question))
        .route("/api/work/sessions/:id/jobs/:job", post(act_on_work_job))
        .route("/remote/model/*path", get(get_model_asset))
        .route("/remote/image/*path", get(get_user_image))
        .route("/remote/audio/*path", get(get_user_audio))
        .nest_service(
            "/",
            ServeDir::new(&frontend_dir).not_found_service(
                ServeDir::new(&frontend_dir).append_index_html_on_directories(true),
            ),
        )
        .layer(tower_http::cors::CorsLayer::permissive())
        .with_state(state);

    let addr = format!("0.0.0.0:{}", port);
    info!("[Remote] 远程访问 HTTP 服务启动: http://{}", addr);

    // 端口变更重启时，旧监听器被 abort 后端口释放存在短暂延迟，
    // 此处带重试绑定，避免立即重启报 AddrInUse。
    let listener = {
        let mut attempt = 0;
        loop {
            match tokio::net::TcpListener::bind(&addr).await {
                Ok(l) => break l,
                Err(e) => {
                    attempt += 1;
                    if attempt >= 5 {
                        tracing::error!("[Remote] 监听 {} 失败: {}", addr, e);
                        return;
                    }
                    tracing::warn!(
                        "[Remote] 监听 {} 失败（第 {} 次重试）: {}",
                        addr,
                        attempt,
                        e
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                }
            }
        }
    };

    if let Err(e) = axum::serve(listener, app).await {
        tracing::error!("[Remote] HTTP 服务运行出错: {}", e);
    }
}

// ── 服务器生命周期管理（支持运行时改端口 / 启停）─────────────────

/// 正在运行的远程服务器句柄
struct RemoteServerHandle {
    port: u16,
    task: tauri::async_runtime::JoinHandle<()>,
}

static REMOTE_SERVER: OnceLock<Mutex<Option<RemoteServerHandle>>> = OnceLock::new();

fn remote_server_lock() -> &'static Mutex<Option<RemoteServerHandle>> {
    REMOTE_SERVER.get_or_init(|| Mutex::new(None))
}

/// 根据当前配置同步远程服务器状态（启动 / 停止 / 重启到新端口）。
///
/// 幂等：配置未变化时不重复操作。由配置保存（`save_config`）与启动流程调用，
/// 从而支持在运行时修改监听端口或启用开关，无需重启应用。
pub fn sync_remote_server(app_state: Arc<AppState>) {
    // 初始化完成（含种子记忆注入与情绪/语义语料嵌入预加载）前不开放远程 API。
    if !app_state.is_initialized() {
        tracing::debug!("[Remote] 应用尚未完成初始化，跳过远程服务器同步");
        return;
    }

    let enabled = app_state
        .config
        .read()
        .get_all()
        .network
        .remote_access
        .enabled;
    let port = app_state
        .config
        .read()
        .get_all()
        .network
        .remote_access
        .port;

    let mut guard = match remote_server_lock().lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };

    let running_port = guard.as_ref().map(|h| h.port);

    match (enabled, running_port) {
        // 未启用：确保已停止
        (false, Some(_)) => {
            if let Some(h) = guard.take() {
                h.task.abort();
                tracing::info!("[Remote] 远程访问已关闭，HTTP 服务已停止");
            }
        }
        // 未启用且未运行：无操作
        (false, None) => {}
        // 已启用，端口未变且正在运行：无操作
        (true, Some(p)) if p == port => {}
        // 已启用：启动或重启到新端口
        (true, _) => {
            if let Some(h) = guard.take() {
                h.task.abort();
                tracing::info!("[Remote] 端口变更，重启 HTTP 服务 -> {}", port);
            }
            let state_for_server = app_state.clone();
            let task = tauri::async_runtime::spawn(async move {
                start_server(state_for_server, port).await;
            });
            *guard = Some(RemoteServerHandle { port, task });
            tracing::info!("[Remote] 远程访问已开启，HTTP 服务监听端口 {}", port);
        }
    }
}

fn get_frontend_dir() -> PathBuf {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));

    let prod_path = exe_dir.join("remote").join("frontend");
    if prod_path.exists() {
        return prod_path;
    }

    let dev_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("remote")
        .join("frontend");
    if dev_path.exists() {
        return dev_path;
    }

    PathBuf::from(".")
}
