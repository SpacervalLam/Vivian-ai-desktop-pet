use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use parking_lot::RwLock;
use serde_json::json;
use tauri::{AppHandle, Emitter};
use tokio::sync::mpsc;
use tokio::sync::Semaphore;

use crate::config::manager::{AppConfig, TaskRouteConfig, WorkModelProfile};
use crate::error::{VivianError, VivianResult};
use crate::providers::base::TASK_WORK_AGENT;
use super::compatibility::{Feature, Target};
use super::routing::candidate_messages;
use crate::providers::base::{
    scope_provider_call, BaseProvider, ChatResponse, LLMRequest, ProviderCallOptions, StreamEvent,
    ToolDefinition,
};
use crate::providers::factory::{
    create_task_provider, provider_configuration_complete, ClientCache,
};
use crate::providers::reasoning::ReasoningPreference;
use crate::providers::usage_store;
use crate::resilience::{classify_llm_error_from_str, error_kind_to_message_key, LlmErrorKind};
use crate::types::response::ChatMessage;

enum RouteProvider<'a> {
    Task {
        route: &'a str,
        provider: &'a Box<dyn BaseProvider>,
    },
    /// 任务自己没配模型，命中它的档位。
    Tier {
        tier: &'a str,
        provider: &'a Box<dyn BaseProvider>,
    },
    Main(&'a Box<dyn BaseProvider>),
    Override(Arc<Box<dyn BaseProvider>>),
}

impl RouteProvider<'_> {
    fn provider(&self) -> &Box<dyn BaseProvider> {
        match self {
            Self::Task { provider, .. } | Self::Tier { provider, .. } | Self::Main(provider) => provider,
            Self::Override(provider) => provider.as_ref(),
        }
    }

    fn source(&self) -> &'static str {
        match self {
            Self::Task { .. } => "task",
            Self::Tier { .. } => "tier",
            Self::Main(_) => "main",
            Self::Override(_) => "work_override",
        }
    }

    fn route(&self) -> &str {
        match self {
            Self::Task { route, .. } => route,
            Self::Tier { tier, .. } => tier,
            Self::Main(_) => "main",
            Self::Override(_) => TASK_WORK_AGENT,
        }
    }
}

// Task and tier IDs can overlap (memory, computer_use).
#[derive(Default)]
struct RouteReasoning {
    tasks: HashMap<String, ReasoningPreference>,
    tiers: HashMap<String, ReasoningPreference>,
}

/// 运行期可热重载的路由快照。
///
/// 由 `ModelRouter::hot_reload_from` 原子替换：所有通过 `for_character` 派生的
/// 角色大脑句柄共享同一个 `live_core`，配置更新后立即生效，不再卡在启动时的旧快照。
struct LiveRouterSnapshot {
    main_provider: Option<Box<dyn BaseProvider>>,
    task_providers: HashMap<String, Box<dyn BaseProvider>>,
    tier_providers: HashMap<String, Box<dyn BaseProvider>>,
    jev_decision: Option<Arc<crate::providers::jev::JevClient>>,
    enable_routing_matrix: bool,
    uses_proxy: bool,
    default_reasoning: ReasoningPreference,
    route_reasoning: RouteReasoning,
    presence_penalty: f64,
    frequency_penalty: f64,
}

enum RouterView<'a> {
    Direct(&'a ModelRouter),
    Live(Arc<LiveRouterSnapshot>),
}

impl<'a> RouterView<'a> {
    fn main_provider(&self) -> Option<&Box<dyn BaseProvider>> {
        match self {
            Self::Direct(r) => r.main_provider.as_ref().as_ref(),
            Self::Live(s) => s.main_provider.as_ref(),
        }
    }

    fn task_providers(&self) -> &HashMap<String, Box<dyn BaseProvider>> {
        match self {
            Self::Direct(r) => r.task_providers.as_ref(),
            Self::Live(s) => &s.task_providers,
        }
    }

    fn tier_providers(&self) -> &HashMap<String, Box<dyn BaseProvider>> {
        match self {
            Self::Direct(r) => r.tier_providers.as_ref(),
            Self::Live(s) => &s.tier_providers,
        }
    }

    fn enable_routing_matrix(&self) -> bool {
        match self {
            Self::Direct(r) => r.enable_routing_matrix,
            Self::Live(s) => s.enable_routing_matrix,
        }
    }

    fn uses_proxy(&self) -> bool {
        match self {
            Self::Direct(r) => r.uses_proxy,
            Self::Live(s) => s.uses_proxy,
        }
    }

    fn jev_decision(&self) -> Option<Arc<crate::providers::jev::JevClient>> {
        match self {
            Self::Direct(r) => r.jev_decision.clone(),
            Self::Live(s) => s.jev_decision.clone(),
        }
    }

    fn default_reasoning(&self) -> ReasoningPreference {
        match self {
            Self::Direct(r) => r.default_reasoning,
            Self::Live(s) => s.default_reasoning,
        }
    }

    fn route_reasoning(&self) -> &RouteReasoning {
        match self {
            Self::Direct(r) => r.route_reasoning.as_ref(),
            Self::Live(s) => &s.route_reasoning,
        }
    }

    fn presence_penalty(&self) -> f64 {
        match self {
            Self::Direct(r) => r.presence_penalty,
            Self::Live(s) => s.presence_penalty,
        }
    }

    fn frequency_penalty(&self) -> f64 {
        match self {
            Self::Direct(r) => r.frequency_penalty,
            Self::Live(s) => s.frequency_penalty,
        }
    }
}

/// 两级并发许可：同时持有单角色公平配额与全局天花板配额，Drop 时自动归还。
struct RoutePermit {
    _char_permit: Option<tokio::sync::OwnedSemaphorePermit>,
    _global_permit: Option<tokio::sync::OwnedSemaphorePermit>,
}

/// 模型路由
///
/// 职责：
/// - 按 `routing_matrix` 将任务分发到对应 provider
/// - 每个角色大脑拥有隔离的句柄（独立温度覆盖、搜索覆盖、并发配额、事件冷却、用量归属）
/// - 支持原子热重载（`hot_reload_from`）：配置变更后所有运行中的角色大脑即时生效
/// - 支持角色专属对话路由（`companion_<char>`）与角色专属大脑认知路由
///   （`<cognition_task>_<char>` → `brain_<char>` → 全局认知路由/档位 → `companion_<char>` → `main`）
/// - 支持 fallback：任务 provider 失败后自动按隔离回退链尝试，绝不跨角色借用其他角色模型
/// - 主 LLM API（`config.ai`）是必须配置的；路由矩阵可选启用
/// - 任务 provider 出错并回退时，通过 `chat:route_fallback` 事件通知前端
/// - 任务 provider 调用结果（成功/失败）通过 `chat:route_status` 事件通知前端
/// - 支持联网搜索开关、代理配置与客户端缓存
#[derive(Clone)]
pub struct ModelRouter {
    default_character: Option<String>,
    /// 主 LLM API provider —— 由 `config.ai` 构建，必须配置
    main_provider: Arc<Option<Box<dyn BaseProvider>>>,
    /// 任务专属 provider —— 每个任务独立配置的模型实例
    task_providers: Arc<HashMap<String, Box<dyn BaseProvider>>>,
    /// 档位 provider —— 任务没配模型时按所属档位取
    ///
    /// 与 `task_providers` 分开存，是因为两者语义不同：任务是"契约与并发"，
    /// 档位是"模型选择"。解析时任务级配置优先，档位只做兜底。
    tier_providers: Arc<HashMap<String, Box<dyn BaseProvider>>>,
    /// Native decision endpoint; Jev does not implement chat completions.
    jev_decision: Option<Arc<crate::providers::jev::JevClient>>,
    /// 热重载共享内核：`Some(snapshot)` 时所有派生的角色句柄统一从最新快照解析路由
    live_core: Arc<RwLock<Option<Arc<LiveRouterSnapshot>>>>,
    ambient_daily_tokens: Arc<std::sync::atomic::AtomicU64>,
    ambient_hourly_calls: Arc<std::sync::atomic::AtomicU32>,
    /// 工作智能体模型热切换覆盖
    reasoning_override: Arc<RwLock<Option<Arc<Box<dyn BaseProvider>>>>>,
    /// 是否启用路由矩阵（关闭时所有请求走主 LLM API）
    enable_routing_matrix: bool,
    /// 全局联网搜索开关
    enable_search: Arc<AtomicBool>,
    /// 角色句柄私有的运行时温度覆盖（绝不污染其他角色或共享 provider 实例）
    character_temp_override: Arc<RwLock<Option<f64>>>,
    /// 角色句柄私有的联网搜索覆盖（绝不污染其他角色或共享 provider 实例）
    character_search_override: Arc<RwLock<Option<bool>>>,
    /// 客户端缓存
    client_cache: ClientCache,
    /// Tauri AppHandle —— 用于在路由回退时 emit `chat:route_fallback` 事件
    /// 启动时由 `lib.rs` 注入；未注入时不发事件（仅日志）
    app_handle: Arc<RwLock<Option<AppHandle>>>,
    /// 全局路由回退事件转发开关（供远程入口等非角色绑定调用使用）
    emit_enabled: Arc<AtomicBool>,
    /// 按角色独立计数的路由回退事件转发开关（仅在对应角色前台对话期间开启）
    emit_enabled_chars: Arc<RwLock<HashMap<String, usize>>>,
    /// 全局按任务分组的并发天花板信号量
    ///
    /// 与 `char_semaphores` 组成两级公平并发隔离：
    /// 单角色在每组最多占 `PER_CHARACTER_LANE_CAP` 并发，防止单一角色慢请求耗尽全局配额。
    semaphores: Arc<HashMap<String, Arc<Semaphore>>>,
    /// 单角色按任务分组的独立并发信号量：`(character_id, group) -> Semaphore`
    char_semaphores: Arc<RwLock<HashMap<(String, String), Arc<Semaphore>>>>,
    /// LLM 错误 toast 冷却追踪：`(character_id, error_kind)` → 上次发送时间，按角色隔离
    error_toast_cooldown: Arc<RwLock<HashMap<(String, LlmErrorKind), Instant>>>,
    /// 路由回退事件冷却追踪：`(character_id, task_type)` → 上次发送时间，按角色隔离
    route_fallback_cooldown: Arc<RwLock<HashMap<(String, String), Instant>>>,
    /// 是否走代理链路（基于 `config.network.proxy_mode` 判断，非 direct 即视为走代理）
    uses_proxy: bool,
    /// Structured Outputs strict 模式熔断标记
    strict_broken: Arc<RwLock<HashSet<String>>>,
    /// 全局默认推理偏好（来自 `config.ai.reasoning`）
    default_reasoning: ReasoningPreference,
    /// 各任务路由自身的默认推理偏好。
    route_reasoning: Arc<RouteReasoning>,
    /// 当前工作模型的默认推理偏好。
    work_reasoning: Arc<RwLock<Option<ReasoningPreference>>>,
    /// 陪伴对话默认存在惩罚（`config.ai.presence_penalty`）。
    presence_penalty: f64,
    /// 陪伴对话默认频率惩罚（`config.ai.frequency_penalty`）。
    frequency_penalty: f64,
}

/// Only spoken outputs receive character repetition penalties.
fn is_conversational_task(task_type: &str) -> bool {
    super::task_catalog::find(task_type).map(|spec| spec.spoken).unwrap_or(false)
}

/// 任务 → 信号量分组的全局并发上限
///
/// 多角色独立大脑并行运行时，全局上限提供整体保护天花板，
/// 单角色公平配额由 `PER_CHARACTER_LANE_CAP` 隔离控制，避免一个角色卡死拖垮其他角色。
const SEMAPHORE_GROUP_CHAT_REASONING: usize = 6;
const SEMAPHORE_GROUP_MEMORY_REFLECTION: usize = 4;
const SEMAPHORE_GROUP_AUXILIARY: usize = 4;
const SEMAPHORE_GROUP_ENVIRONMENT: usize = 1;
/// 工作智能体并发额度：单列一组，避免它长时间占用陪伴对话的额度
const SEMAPHORE_GROUP_WORK_AGENT: usize = 2;
/// 单角色在任意共享分组下的最大并发配额，保障多角色大脑彼此不饿死
const PER_CHARACTER_LANE_CAP: usize = 2;

/// LLM 错误 toast 冷却时间：同类错误在此时间内不重复弹窗
const ERROR_TOAST_COOLDOWN_SECS: u64 = 60;

/// 路由回退事件冷却时间：同一任务在此时间内的回退不重复发 toast
const ROUTE_FALLBACK_COOLDOWN_SECS: u64 = 120;

/// 解析任务类型对应的信号量分组名
///
/// 返回 (组名, 并发上限)，由 `ModelRouter::new` 在构造时据此创建 Semaphore
fn semaphore_for_task(task_type: &str) -> (&'static str, usize) {
    match super::task_catalog::find(task_type).as_deref().map(|spec| spec.concurrency.as_str()) {
        Some("memory") => ("memory_reflection", SEMAPHORE_GROUP_MEMORY_REFLECTION),
        Some("work") => ("work_agent", SEMAPHORE_GROUP_WORK_AGENT),
        Some("auxiliary") => ("auxiliary", SEMAPHORE_GROUP_AUXILIARY),
        Some("environment") => ("environment", SEMAPHORE_GROUP_ENVIRONMENT),
        _ => ("chat_reasoning", SEMAPHORE_GROUP_CHAT_REASONING),
    }
}

/// 执行类路由（`execution` / `work` 档及其下属任务）未显式配置输出上限时，
/// 按服务商分级取工作模型默认值，避免退回聊天用的 2048 限制长代码输出。
fn apply_execution_budget(route_key: &str, cfg: &mut TaskRouteConfig) {
    let execution_like = matches!(route_key, "execution" | "work")
        || super::task_catalog::tier_of(route_key)
            .is_some_and(|tier| matches!(tier, "execution" | "work"));
    if execution_like && cfg.max_tokens.is_none() {
        cfg.max_tokens = Some(crate::providers::factory::work_model_default_max_tokens(
            &cfg.provider_type,
            &cfg.endpoint,
        ));
    }
}

/// 持久化 strict 熔断模型名：避免每次重启对不支持 schema 的模型白跑一次 400
fn strict_broken_path() -> std::path::PathBuf {
    crate::utils::path::get_user_data_dir().join("strict_broken_model")
}

fn load_strict_broken_models() -> HashSet<String> {
    let Ok(raw) = std::fs::read_to_string(strict_broken_path()) else {
        return HashSet::new();
    };
    serde_json::from_str(&raw).unwrap_or_else(|_| {
        // 兼容旧版只保存单个模型名的文件。
        let legacy = raw.trim();
        if legacy.is_empty() {
            HashSet::new()
        } else {
            HashSet::from([legacy.to_string()])
        }
    })
}

fn save_strict_broken_models(models: &HashSet<String>) {
    // Unit tests must not change the user's persistent capability cache.
    if cfg!(test) {
        return;
    }
    if let Ok(bytes) = serde_json::to_vec(models) {
        let _ = crate::utils::fs::atomic_write(&strict_broken_path(), &bytes);
    }
}

impl ModelRouter {
    /// 从一组路由配置构建 provider 表。
    ///
    /// 任务表与档位表共用这段逻辑：空配置跳过、Jev 只接 `simple_judge`、
    /// 执行类补工作模型默认输出上限。
    fn build_providers(
        config: &AppConfig,
        client_cache: &ClientCache,
        entries: &HashMap<String, TaskRouteConfig>,
        is_task: bool,
        jev_decision: &mut Option<Arc<crate::providers::jev::JevClient>>,
        reasoning_out: &mut HashMap<String, ReasoningPreference>,
    ) -> HashMap<String, Box<dyn BaseProvider>> {
        let label = if is_task { "任务" } else { "档位" };
        let mut built = HashMap::new();
        for (key, route_config) in entries {
            // 跳过空配置（未填写 model 或 endpoint）→ 交给下一层解析兜底
            if !provider_configuration_complete(route_config) {
                tracing::debug!("[ModelRouter] {label} {key} 未配置完整，跳过");
                continue;
            }
            if is_task && key == "simple_judge" && route_config.provider_type == "jev" {
                match crate::providers::jev::JevClient::new(route_config) {
                    Ok(client) => *jev_decision = Some(Arc::new(client)),
                    Err(e) => tracing::warn!("[ModelRouter] Jev route invalid: {e}"),
                }
                continue;
            }
            if route_config.provider_type == "jev" {
                tracing::warn!("[ModelRouter] Jev 只接 simple_judge，跳过 {label} {key}");
                continue;
            }
            let mut cfg = route_config.clone();
            apply_execution_budget(key, &mut cfg);
            // 任务契约自带的采样默认值：只在用户没填时生效，用户配置始终优先。
            if let Some(spec) = super::task_catalog::find(key).filter(|_| is_task) {
                if cfg.temperature.is_none() { cfg.temperature = spec.temperature; }
                if cfg.max_tokens.is_none() { cfg.max_tokens = spec.max_tokens; }
            }
            match create_task_provider(&cfg, config, client_cache) {
                Ok(provider) => {
                    tracing::info!(
                        "[ModelRouter] {label} {key} 绑定模型 {} @ {}",
                        cfg.model,
                        cfg.endpoint
                    );
                    if let Some(reasoning) = cfg.reasoning {
                        reasoning_out.insert(key.clone(), reasoning);
                    }
                    built.insert(key.clone(), provider);
                }
                Err(e) => tracing::warn!(
                    "[ModelRouter] 创建 {label} {key} 的 provider 失败: {}，跳过",
                    e
                ),
            }
        }
        built
    }

    fn build_snapshot(config: &AppConfig, client_cache: &ClientCache) -> LiveRouterSnapshot {
        // 1. 主 LLM API provider（来自 config.ai）
        //    本地或声明为无鉴权的协议允许 api_key 为空。
        let main_provider: Option<Box<dyn BaseProvider>> = {
            let api_key = config.ai.api_key.as_deref().unwrap_or("").trim();
            let endpoint = config.ai.endpoint.as_deref().unwrap_or("").trim();
            let model = config.ai.model.trim();
            let task_config = crate::config::manager::TaskRouteConfig {
                provider_type: config.ai.provider.clone(),
                model: model.to_string(),
                api_key: api_key.to_string(),
                endpoint: endpoint.to_string(),
                api_secret: config.ai.api_secret.clone().unwrap_or_default(),
                app_id: config.ai.app_id.clone().unwrap_or_default(),
                send_temperature: None,
                send_max_tokens: None,
                reasoning_overrides: config.ai.reasoning_overrides.clone(),
                temperature: None,
                max_tokens: None,
                context_window: None,
                reasoning: None,
            };
            if !provider_configuration_complete(&task_config) {
                tracing::warn!("[ModelRouter] 主 LLM API 未配置完整，跳过创建 main_provider");
                None
            } else {
                match create_task_provider(&task_config, config, client_cache) {
                    Ok(p) => {
                        tracing::info!(
                            "[ModelRouter] 主 LLM API 已绑定: {} @ {} ({})",
                            model,
                            endpoint,
                            config.ai.provider
                        );
                        Some(p)
                    }
                    Err(e) => {
                        tracing::warn!("[ModelRouter] 创建主 LLM API provider 失败: {}", e);
                        None
                    }
                }
            }
        };

        // 2. 任务与档位 provider（来自 routing_matrix / routing_tiers）
        //    仅在 enable_routing_matrix=true 时构建；关闭时跳过，所有任务回退到主 API
        let mut jev_decision = None;
        let mut route_reasoning = RouteReasoning::default();
        let (task_providers, tier_providers) = if config.enable_routing_matrix {
            let tasks = Self::build_providers(
                config,
                client_cache,
                &config.routing_matrix,
                true,
                &mut jev_decision,
                &mut route_reasoning.tasks,
            );
            let tiers = Self::build_providers(
                config,
                client_cache,
                &config.routing_tiers,
                false,
                &mut jev_decision,
                &mut route_reasoning.tiers,
            );
            (tasks, tiers)
        } else {
            tracing::info!(
                "[ModelRouter] 路由矩阵未启用，所有任务走主 LLM API（{} 个任务配置、{} 个档位配置已忽略）",
                config.routing_matrix.len(),
                config.routing_tiers.len()
            );
            (HashMap::new(), HashMap::new())
        };

        // 3. 无任何可用 provider 时记录警告，以空 provider 构造 router（运行期 query 返回错误）
        if main_provider.is_none() && task_providers.is_empty() && tier_providers.is_empty() {
            tracing::warn!(
                "[ModelRouter] 主 LLM API 与路由矩阵均未配置，以空 provider 启动（等待用户配置）"
            );
        }

        LiveRouterSnapshot {
            main_provider,
            task_providers,
            tier_providers,
            jev_decision,
            enable_routing_matrix: config.enable_routing_matrix,
            uses_proxy: config.network.proxy_mode != "direct"
                || !config.network.quic_proxy_url.trim().is_empty()
                || !config.network.quic_tunnel_urls.trim().is_empty(),
            default_reasoning: config.ai.reasoning.unwrap_or(ReasoningPreference::AUTO),
            route_reasoning,
            presence_penalty: config.ai.presence_penalty,
            frequency_penalty: config.ai.frequency_penalty,
        }
    }

    fn active_view(&self) -> RouterView<'_> {
        if let Some(live) = self.live_core.read().as_ref() {
            RouterView::Live(Arc::clone(live))
        } else {
            RouterView::Direct(self)
        }
    }

    pub fn new(config: &AppConfig) -> VivianResult<Self> {
        let client_cache: ClientCache = Arc::new(RwLock::new(HashMap::new()));
        let snapshot = Self::build_snapshot(config, &client_cache);

        // 4. 恢复工作智能体模型覆盖（若配置了 active_work_model）
        //    使重启 / save 后 reload 的新 router 自动沿用用户选中的工作模型，无需重新切换
        let reasoning_override = Self::build_reasoning_override(config, &client_cache);

        Ok(Self {
            main_provider: Arc::new(snapshot.main_provider),
            task_providers: Arc::new(snapshot.task_providers),
            tier_providers: Arc::new(snapshot.tier_providers),
            jev_decision: snapshot.jev_decision,
            live_core: Arc::new(RwLock::new(None)),
            ambient_daily_tokens: Arc::new(std::sync::atomic::AtomicU64::new(config.world.ambient_daily_tokens)),
            ambient_hourly_calls: Arc::new(std::sync::atomic::AtomicU32::new(config.world.ambient_hourly_calls)),
            reasoning_override: Arc::new(RwLock::new(reasoning_override)),
            enable_routing_matrix: snapshot.enable_routing_matrix,
            default_character: None,
            enable_search: Arc::new(AtomicBool::new(false)),
            character_temp_override: Arc::new(RwLock::new(None)),
            character_search_override: Arc::new(RwLock::new(None)),
            client_cache,
            app_handle: Arc::new(RwLock::new(None)),
            emit_enabled: Arc::new(AtomicBool::new(false)),
            emit_enabled_chars: Arc::new(RwLock::new(HashMap::new())),
            semaphores: Arc::new(Self::build_semaphores()),
            char_semaphores: Arc::new(RwLock::new(HashMap::new())),
            error_toast_cooldown: Arc::new(RwLock::new(HashMap::new())),
            route_fallback_cooldown: Arc::new(RwLock::new(HashMap::new())),
            uses_proxy: snapshot.uses_proxy,
            strict_broken: Arc::new(RwLock::new(load_strict_broken_models())),
            default_reasoning: snapshot.default_reasoning,
            route_reasoning: Arc::new(snapshot.route_reasoning),
            work_reasoning: Arc::new(RwLock::new(
                config
                    .active_work_model
                    .as_deref()
                    .and_then(|id| config.work_models.iter().find(|m| m.id == id))
                    .and_then(|profile| profile.route.reasoning),
            )),
            presence_penalty: snapshot.presence_penalty,
            frequency_penalty: snapshot.frequency_penalty,
        })
    }

    /// 原子热重载：用新配置重建所有 provider 并原地切换共享内核。
    ///
    /// 所有已经启动的角色大脑（`Brain` / `ChatChain` / `ProactiveController` / `AugmentReplyService`）
    /// 持有的 `for_character` 句柄会立即读取新配置，无需重启实例。
    pub fn hot_reload_from(&self, config: &AppConfig) -> VivianResult<()> {
        tracing::info!("[ModelRouter] 正在对所有运行中的角色大脑执行原子热重载...");
        self.clear_client_cache();
        let snapshot = Self::build_snapshot(config, &self.client_cache);
        let global_search = self.enable_search.load(Ordering::Relaxed);
        if global_search {
            if let Some(p) = snapshot.main_provider.as_ref() {
                p.set_enable_search(true);
            }
            for provider in snapshot.task_providers.values() {
                provider.set_enable_search(true);
            }
            for provider in snapshot.tier_providers.values() {
                provider.set_enable_search(true);
            }
        }
        let new_override = Self::build_reasoning_override(config, &self.client_cache);
        let new_work_reasoning = config
            .active_work_model
            .as_deref()
            .and_then(|id| config.work_models.iter().find(|m| m.id == id))
            .and_then(|profile| profile.route.reasoning);
        *self.reasoning_override.write() = new_override;
        *self.work_reasoning.write() = new_work_reasoning;
        *self.strict_broken.write() = load_strict_broken_models();
        let mut configured_endpoints: HashSet<String> = HashSet::new();
        if let Some(p) = snapshot.main_provider.as_ref() {
            configured_endpoints.insert(p.get_endpoint().to_string());
        }
        for p in snapshot.task_providers.values() {
            configured_endpoints.insert(p.get_endpoint().to_string());
        }
        for p in snapshot.tier_providers.values() {
            configured_endpoints.insert(p.get_endpoint().to_string());
        }
        if let Some(jev) = snapshot.jev_decision.as_ref() {
            configured_endpoints.insert(jev.endpoint().to_string());
        }
        for profile in &config.work_models {
            if !profile.route.endpoint.trim().is_empty() {
                configured_endpoints.insert(profile.route.endpoint.clone());
            }
        }
        if config.memory.embedding.enabled && !config.memory.embedding.endpoint.trim().is_empty() {
            configured_endpoints.insert(config.memory.embedding.endpoint.clone());
        }
        if config.memory.vector_store.source.eq_ignore_ascii_case("external")
            && !config.memory.vector_store.external_url.trim().is_empty()
            && !super::quota_alerts::is_local_endpoint(&config.memory.vector_store.external_url)
        {
            configured_endpoints.insert(config.memory.vector_store.external_url.clone());
        }
        if let Some(image_gen) = config.routing_matrix.get("image_gen") {
            if !image_gen.endpoint.trim().is_empty()
                && !super::quota_alerts::is_local_endpoint(&image_gen.endpoint)
            {
                configured_endpoints.insert(image_gen.endpoint.clone());
            }
        }
        for provider_id in &config.web_search.providers {
            match provider_id.trim().to_ascii_lowercase().as_str() {
                "deepseek" => {
                    let base = config.web_search.deepseek.base_url.trim().trim_end_matches('/');
                    let base = if base.is_empty() {
                        "https://api.deepseek.com/anthropic/v1"
                    } else {
                        base
                    };
                    configured_endpoints.insert(format!("{base}/messages"));
                }
                "tavily" => {
                    configured_endpoints.insert("https://api.tavily.com/search".to_string());
                }
                "exa" => {
                    let base = config.web_search.exa.base_url.trim();
                    configured_endpoints.insert(if base.is_empty() {
                        "https://api.exa.ai".to_string()
                    } else {
                        base.to_string()
                    });
                }
                "perplexity" => {
                    let base = config.web_search.perplexity.base_url.trim();
                    configured_endpoints.insert(if base.is_empty() {
                        "https://api.perplexity.ai".to_string()
                    } else {
                        base.to_string()
                    });
                }
                "openai" => {
                    let base = config.web_search.openai.base_url.trim();
                    configured_endpoints.insert(if base.is_empty() {
                        "https://api.openai.com/v1".to_string()
                    } else {
                        base.to_string()
                    });
                }
                "xai" => {
                    let base = config.web_search.xai.base_url.trim();
                    configured_endpoints.insert(if base.is_empty() {
                        "https://api.x.ai/v1".to_string()
                    } else {
                        base.to_string()
                    });
                }
                "anthropic" => {
                    let base = config.web_search.anthropic.base_url.trim();
                    configured_endpoints.insert(if base.is_empty() {
                        "https://api.anthropic.com/v1".to_string()
                    } else {
                        base.to_string()
                    });
                }
                _ => {}
            }
        }
        match config.speech_recognition.engine.trim().to_ascii_lowercase().as_str() {
            "aliyun" => {
                configured_endpoints.insert("https://nls-meta.cn-shanghai.aliyuncs.com/".to_string());
            }
            "azure" => {
                let region = config.speech_recognition.azure.speech_region.trim();
                if !region.is_empty() {
                    configured_endpoints.insert(format!(
                        "https://{region}.stt.speech.microsoft.com/speech/recognition/conversation/cognitiveservices/v1"
                    ));
                }
            }
            "openai_whisper" | "openaiwhisper" => {
                let base = config
                    .speech_recognition
                    .openai_whisper
                    .base_url
                    .trim()
                    .trim_end_matches('/');
                let base = if base.is_empty() {
                    "https://api.openai.com"
                } else {
                    base
                };
                configured_endpoints.insert(format!("{base}/v1/audio/transcriptions"));
            }
            "gemini_transcribe" | "geminitranscribe" | "gemini" => {
                let raw = config
                    .speech_recognition
                    .gemini_transcribe
                    .base_url
                    .trim()
                    .trim_end_matches('/');
                let endpoint = if raw.is_empty() {
                    "https://generativelanguage.googleapis.com/v1beta/interactions".to_string()
                } else if raw.ends_with("/interactions") {
                    raw.to_string()
                } else if let Ok(mut url) = reqwest::Url::parse(raw) {
                    let path = url.path().trim_end_matches('/');
                    if path.is_empty() {
                        url.set_path("/v1beta/interactions");
                        url.to_string()
                    } else if path == "/v1" || path == "/v1beta" {
                        url.set_path(&format!("{path}/interactions"));
                        url.to_string()
                    } else {
                        format!("{raw}/interactions")
                    }
                } else {
                    format!("{raw}/interactions")
                };
                configured_endpoints.insert(endpoint);
            }
            _ => {}
        }
        if config.realtime_voice.enabled {
            if config.realtime_voice.provider == "moss_live" {
                if let Ok(endpoint) = config.realtime_voice.moss.http_endpoint() {
                    configured_endpoints.insert(endpoint);
                }
            } else if config.realtime_voice.provider.eq_ignore_ascii_case("gemini_live") {
                configured_endpoints
                    .insert(crate::speech::realtime_voice::GEMINI_LIVE_ENDPOINT.to_string());
            } else {
                configured_endpoints
                    .insert(crate::speech::realtime_voice::DOUBAO_ENDPOINT.to_string());
            }
        }
        self.ambient_daily_tokens.store(config.world.ambient_daily_tokens, std::sync::atomic::Ordering::Relaxed);
        self.ambient_hourly_calls.store(config.world.ambient_hourly_calls, std::sync::atomic::Ordering::Relaxed);
        *self.live_core.write() = Some(Arc::new(snapshot));
        let handle = self.app_handle.read().clone();
        super::quota_alerts::prune_quota_alerts_not_in(handle.as_ref(), &configured_endpoints);
        tracing::info!("[ModelRouter] 原子热重载完成（全部角色大脑已同步最新模型路由）");
        Ok(())
    }

    /// 当前是否走代理链路（基于 `config.network.proxy_mode`）
    ///
    /// `direct` 为直连，`system`/`custom`/`manual` 均视为走代理。
    /// 辅助任务可据此延长超时（代理链路通常比直连慢）。
    pub fn uses_proxy(&self) -> bool {
        self.active_view().uses_proxy()
    }

    /// 依据配置构建工作智能体模型覆盖 provider（reasoning 任务）
    ///
    /// 查找 `config.active_work_model` 命中的预置项，配置完整时构建 provider；
    /// 未配置/未命中/配置不完整时返回 None（走默认路由）。
    fn build_reasoning_override(
        config: &AppConfig,
        client_cache: &ClientCache,
    ) -> Option<Arc<Box<dyn BaseProvider>>> {
        let active_id = config.active_work_model.as_deref()?;
        let profile: &WorkModelProfile = config
            .work_models
            .iter()
            .find(|m| m.id.as_str() == active_id)?;
        let cfg = &profile.route;
        if !provider_configuration_complete(cfg) {
            tracing::warn!(
                "[ModelRouter] 工作智能体模型 {} 配置不完整，跳过恢复覆盖",
                profile.name
            );
            return None;
        }
        // 用户填写的预算优先；未填写时使用编程默认预算。发送开关由 factory 应用。
        let mut cfg = cfg.clone();
        cfg.send_max_tokens = Some(cfg.send_max_tokens.unwrap_or(true));
        cfg.max_tokens = cfg.max_tokens.or_else(|| {
            Some(crate::providers::factory::work_model_default_max_tokens(
                &cfg.provider_type,
                &cfg.endpoint,
            ))
        });
        match create_task_provider(&cfg, config, client_cache) {
            Ok(p) => {
                // 工作智能体请求省略 temperature（服务端默认）：
                // 编程任务要确定性，且推理模型对非默认温度敏感
                p.set_omit_temperature(cfg.send_temperature.is_none());
                tracing::info!(
                    "[ModelRouter] 已恢复工作智能体模型覆盖: {} @ {}",
                    cfg.model,
                    cfg.endpoint
                );
                Some(Arc::new(p))
            }
            Err(e) => {
                tracing::warn!("[ModelRouter] 恢复工作智能体模型 provider 失败: {}", e);
                None
            }
        }
    }

    /// 构建按任务分组的全局并发信号量表
    fn build_semaphores() -> HashMap<String, Arc<Semaphore>> {
        let mut map = HashMap::new();
        map.insert(
            "chat_reasoning".to_string(),
            Arc::new(Semaphore::new(SEMAPHORE_GROUP_CHAT_REASONING)),
        );
        map.insert(
            "memory_reflection".to_string(),
            Arc::new(Semaphore::new(SEMAPHORE_GROUP_MEMORY_REFLECTION)),
        );
        map.insert(
            "auxiliary".to_string(),
            Arc::new(Semaphore::new(SEMAPHORE_GROUP_AUXILIARY)),
        );
        map.insert(
            "environment".to_string(),
            Arc::new(Semaphore::new(SEMAPHORE_GROUP_ENVIRONMENT)),
        );
        map.insert(
            "work_agent".to_string(),
            Arc::new(Semaphore::new(SEMAPHORE_GROUP_WORK_AGENT)),
        );
        map
    }

    /// 获取任务对应的全局信号量（已构造的实例，按组名复用）
    fn get_semaphore(&self, task_type: &str) -> Option<Arc<Semaphore>> {
        let (group, _) = semaphore_for_task(task_type);
        self.semaphores.get(group).cloned()
    }

    /// 获取单角色在指定分组下的独立公平并发信号量（懒创建并复用）
    fn get_char_semaphore(&self, character_id: &str, group: &str) -> Arc<Semaphore> {
        let key = (character_id.to_string(), group.to_string());
        if let Some(sem) = self.char_semaphores.read().get(&key) {
            return Arc::clone(sem);
        }
        let mut guard = self.char_semaphores.write();
        Arc::clone(
            guard
                .entry(key)
                .or_insert_with(|| Arc::new(Semaphore::new(PER_CHARACTER_LANE_CAP))),
        )
    }

    /// 是否已配置主 LLM API（`config.ai` 三项字段齐全且 provider 构建成功）
    pub fn has_main_provider(&self) -> bool {
        self.active_view().main_provider().is_some()
    }

    /// 该任务是否被用户显式指定了模型（角色专属覆盖、任务级覆盖或它的档位）。
    ///
    /// 专用判断任务一旦显式配置，通用 `simple_judge` / Jev 捷径必须让路——
    /// 档位配置同样是显式选择，因此一并计入。
    pub fn has_task_provider(&self, task_type: &str) -> bool {
        let view = self.active_view();
        if !view.enable_routing_matrix() {
            return false;
        }
        self.character_primary_route(&view, task_type, "").is_some()
            || view.task_providers().contains_key(task_type)
            || self.tier_route_in(&view, task_type).is_some()
    }

    /// 注入 Tauri AppHandle，启用 `chat:route_fallback` 事件发送能力
    pub fn set_app_handle(&self, handle: AppHandle) {
        *self.app_handle.write() = Some(handle);
    }

    /// 转发 / 暂停全局路由回退事件。
    ///
    /// 只在用户主动发起的请求期间转发；后台主动对话保持静默，避免轮询刷屏。
    pub fn set_emit_enabled(&self, enabled: bool) {
        self.emit_enabled.store(enabled, Ordering::Relaxed);
    }

    /// 按角色维度开启 / 关闭路由回退事件转发（引用计数，支持同角色并发前台请求）。
    ///
    /// 避免在和角色 A 对话时，把角色 B 后台大脑的回退事件误弹到前端。
    pub fn set_emit_enabled_for(&self, character_id: &str, enabled: bool) {
        let trimmed = character_id.trim();
        if trimmed.is_empty() {
            self.set_emit_enabled(enabled);
            return;
        }
        let mut map = self.emit_enabled_chars.write();
        if enabled {
            *map.entry(trimmed.to_string()).or_insert(0) += 1;
        } else if let Some(count) = map.get_mut(trimmed) {
            if *count <= 1 {
                map.remove(trimmed);
            } else {
                *count -= 1;
            }
        }
    }

    fn is_emit_enabled_for(&self, character_id: &str) -> bool {
        if self.emit_enabled.load(Ordering::Relaxed) {
            return true;
        }
        let effective = self.effective_character(character_id);
        if effective.is_empty() {
            return false;
        }
        self.emit_enabled_chars
            .read()
            .get(effective)
            .copied()
            .unwrap_or(0)
            > 0
    }

    /// 设置联网搜索开关。
    ///
    /// - 角色绑定句柄（`for_character`）：仅更新该角色句柄私有覆盖，绝不污染其他角色或共享 provider。
    /// - 全局根句柄：同步到全局标志与当前活跃快照中的 provider。
    pub fn set_enable_search(&self, enable: bool) {
        if let Some(ref char_id) = self.default_character {
            *self.character_search_override.write() = Some(enable);
            tracing::debug!("[ModelRouter] 角色 {} 联网搜索覆盖: {}", char_id, enable);
            return;
        }
        self.enable_search.store(enable, Ordering::Relaxed);
        let view = self.active_view();
        if let Some(p) = view.main_provider() {
            p.set_enable_search(enable);
        }
        for provider in view.task_providers().values() {
            provider.set_enable_search(enable);
        }
        for provider in view.tier_providers().values() {
            provider.set_enable_search(enable);
        }
        tracing::info!("[ModelRouter] 全局联网搜索开关: {}", enable);
    }

    /// 读取联网搜索开关（角色私有覆盖优先于全局开关）
    pub fn is_enable_search(&self) -> bool {
        if let Some(override_val) = *self.character_search_override.read() {
            return override_val;
        }
        self.enable_search.load(Ordering::Relaxed)
    }

    /// 设置 temperature 运行时覆盖（emotion→temperature 映射在每轮对话前调用）。
    ///
    /// - 角色绑定句柄（`for_character`）：仅写入该角色私有的 `character_temp_override`，
    ///   通过请求级 `ProviderCallOptions` 生效，绝不修改共享 `BaseProvider` 实例，实现零串味。
    /// - 全局根句柄：同时更新自身覆盖与当前活跃快照中的 provider。
    pub fn set_temperature_override(&self, temp: Option<f64>) {
        *self.character_temp_override.write() = temp;
        if self.default_character.is_some() {
            return;
        }
        let view = self.active_view();
        if let Some(p) = view.main_provider() {
            p.set_temperature_override(temp);
        }
        for provider in view.task_providers().values() {
            provider.set_temperature_override(temp);
        }
        for provider in view.tier_providers().values() {
            provider.set_temperature_override(temp);
        }
    }

    /// 解析请求的实际推理偏好：请求为 AUTO（未干预）且配置了全局默认时，
    /// 使用全局默认（`config.ai.reasoning`）；请求显式设置的偏好优先。
    fn effective_request_reasoning_in(
        &self,
        view: &RouterView<'_>,
        task_type: &str,
        character_id: &str,
        requested: ReasoningPreference,
    ) -> ReasoningPreference {
        if requested != ReasoningPreference::AUTO {
            return requested;
        }
        let prefs = view.route_reasoning();
        let candidates = self.route_candidates_in(view, task_type, false, character_id);
        let selected = match candidates.first() {
            Some(RouteProvider::Override(_)) => *self.work_reasoning.read(),
            Some(RouteProvider::Task { route, .. }) => prefs.tasks.get(*route).copied(),
            Some(RouteProvider::Tier { tier, .. }) => prefs.tiers.get(*tier).copied(),
            _ => None,
        };
        selected.unwrap_or_else(|| view.default_reasoning())
    }

    /// 本请求应使用的惩罚参数。非"角色说话"的任务返回 `(None, None)`。
    ///
    /// 请求级字段优先（`LLMRequest::with_penalties`），未设置时用配置默认值。
    /// `0.0` 交由 `ProviderBase::sanitize_penalty` 折叠成"不发送"。
    fn conversational_penalties_in(
        &self,
        view: &RouterView<'_>,
        request: &LLMRequest,
    ) -> (Option<f64>, Option<f64>) {
        if !is_conversational_task(&request.task_type) {
            return (None, None);
        }
        (
            Some(request.presence_penalty.unwrap_or_else(|| view.presence_penalty())),
            Some(request.frequency_penalty.unwrap_or_else(|| view.frequency_penalty())),
        )
    }

    fn call_options(&self, request: &LLMRequest) -> ProviderCallOptions {
        let view = self.active_view();
        let effective_char = self.effective_character(request.character_id.as_deref().unwrap_or(""));
        let effective_search = request.enable_search
            || self.character_search_override.read().unwrap_or(false);
        let effective_temperature = request
            .temperature_override
            .or_else(|| *self.character_temp_override.read());
        let fingerprint_source = serde_json::json!({
            "character_id": effective_char,
            "task_type": request.task_type,
            "tools": request.tools,
            "json_schema": request.json_schema,
            "stream": request.stream,
            "include_framework_instructions": request.include_framework_instructions,
            "omit_output_limit": request.omit_output_limit,
        })
        .to_string();
        let (presence_penalty, frequency_penalty) = self.conversational_penalties_in(&view, request);
        ProviderCallOptions {
            include_framework_instructions: request.include_framework_instructions.or_else(||
                request.messages.iter().any(|message| message.role == "system"
                    && message.content.contains("[COMPANION DIALOGUE]")).then_some(false)),
            enable_search: Some(effective_search),
            temperature: effective_temperature,
            max_tokens: request.max_tokens_override,
            omit_output_limit: request.omit_output_limit,
            presence_penalty,
            frequency_penalty,
            reasoning: Some(self.effective_request_reasoning_in(
                &view,
                &request.task_type,
                effective_char,
                request.reasoning,
            )),
            json_schema: request.json_schema.clone().map(Arc::new),
            disable_json_schema: false,
            request_fingerprint: Some(crate::utils::fnv1a_64(&fingerprint_source)),
            response_cache_allowed: Some(request.tools.is_empty() && !effective_search),
            preserve_empty_done: false,
            request_budget: None,
        }
    }

    /// 为一组嵌套 LLM 调用设置请求级默认值，作用域结束时自动恢复。
    pub async fn scope_call_options<F, T>(&self, options: ProviderCallOptions, future: F) -> T
    where
        F: std::future::Future<Output = T>,
    {
        scope_provider_call(options, future).await
    }

    /// 清空客户端缓存
    ///
    /// 用于配置变更时重建客户端。下次创建 provider 时会重新构建并缓存。
    pub fn clear_client_cache(&self) {
        let count = self.client_cache.read().len();
        self.client_cache.write().clear();
        tracing::info!("[ModelRouter] 已清空客户端缓存（{} 条）", count);
    }

    /// 热重载
    ///
    /// 基于新配置重建 providers 与客户端缓存，返回新实例。
    /// 调用方（如 state 层）若已有运行中的角色大脑，应优先调用 `hot_reload_from` 原地更新。
    pub fn reload(config: &AppConfig) -> VivianResult<Self> {
        tracing::info!("[ModelRouter] 模型路由正在重新加载...");
        let new_router = Self::new(config)?;
        tracing::info!("[ModelRouter] 模型路由已重新加载");
        Ok(new_router)
    }

    /// 后台认知任务的临时错误只记日志，保留密钥、余额等需要用户处理的提醒。
    fn quiet_background_error(task: &str, kind: &LlmErrorKind) -> bool {
        (matches!(task, "faithfulness" | "inner_monologue")
            || usage_store::ambient_output_limit(task).is_some())
            && matches!(
                kind,
                LlmErrorKind::Unknown
                    | LlmErrorKind::BadRequest
                    | LlmErrorKind::Timeout
                    | LlmErrorKind::NetworkError
                    | LlmErrorKind::ServerError
                    | LlmErrorKind::Overloaded
            )
    }

    /// 按 (character_id, task_type) 独立冷却，仅在该角色前台转发开启时发送。
    fn emit_route_fallback(&self, task_type: &str, error: &str, character_id: &str) {
        let error_kind = classify_llm_error_from_str(error);
        if !self.is_emit_enabled_for(character_id)
            || Self::quiet_background_error(task_type, &error_kind)
        {
            return;
        }
        let cooldown_key = (character_id.to_string(), task_type.to_string());
        {
            let mut cooldowns = self.route_fallback_cooldown.write();
            let now = Instant::now();
            if let Some(last_time) = cooldowns.get(&cooldown_key) {
                if last_time.elapsed().as_secs() < ROUTE_FALLBACK_COOLDOWN_SECS {
                    return;
                }
            }
            cooldowns.insert(cooldown_key, now);
        }
        let message_key = error_kind_to_message_key(&error_kind);
        let handle_guard = self.app_handle.read();
        if let Some(handle) = handle_guard.as_ref() {
            let _ = handle.emit(
                "chat:route_fallback",
                json!({
                    "task_type": task_type,
                    "error": error,
                    "error_kind": error_kind,
                    "message_key": message_key,
                    "character_id": character_id,
                    "fallback_to": "main",
                }),
            );
        }
    }

    /// 内部：发送路由状态事件（任务专属 provider 调用结果）
    fn emit_route_status(&self, task_type: &str, status: &str) {
        let handle_guard = self.app_handle.read();
        if let Some(handle) = handle_guard.as_ref() {
            let _ = handle.emit(
                "chat:route_status",
                json!({
                    "task_type": task_type,
                    "status": status,
                }),
            );
        }
    }

    /// 内部：发送 LLM 错误 toast 事件（按 `(character_id, error_kind)` 独立冷却）
    fn emit_llm_error_toast(
        &self,
        task_type: &str,
        error: &str,
        endpoint: &str,
        character_id: &str,
    ) {
        if crate::companion_quiet::blocks_route(task_type) {
            return;
        }

        let error_kind = classify_llm_error_from_str(error);

        if matches!(error_kind, LlmErrorKind::CircuitBreakerOpen)
            || Self::quiet_background_error(task_type, &error_kind)
        {
            return;
        }

        let cooldown = match error_kind {
            LlmErrorKind::InvalidApiKey
            | LlmErrorKind::InsufficientBalance
            | LlmErrorKind::QuotaExceeded
            | LlmErrorKind::ModelNotFound
            | LlmErrorKind::RegionNotSupported
            | LlmErrorKind::PermissionDenied => 300,
            _ => ERROR_TOAST_COOLDOWN_SECS,
        };

        let cooldown_key = (character_id.to_string(), error_kind.clone());
        {
            let mut cooldowns = self.error_toast_cooldown.write();
            let now = Instant::now();
            if let Some(last_time) = cooldowns.get(&cooldown_key) {
                if last_time.elapsed().as_secs() < cooldown {
                    return;
                }
            }
            cooldowns.insert(cooldown_key, now);
        }

        let message_key = error_kind_to_message_key(&error_kind);
        let handle_guard = self.app_handle.read();
        if let Some(handle) = handle_guard.as_ref() {
            let _ = handle.emit(
                "llm:error",
                json!({
                    "task_type": task_type,
                    "error": error,
                    "error_kind": error_kind,
                    "message_key": message_key,
                    "character_id": character_id,
                    "endpoint": endpoint,
                }),
            );
        }
    }

    /// 派生角色专属的隔离路由器视图：
    /// - 共享热重载内核（`live_core`）、连接池缓存与全局保护天花板信号量
    /// - 拥有独立的 `default_character`、私有 `character_temp_override`、私有 `character_search_override`
    /// - 运行期按角色隔离并发配额、回退冷却、错误提示冷却、token 用量归属与认知模型路由
    pub fn for_character(&self, character: &str) -> Self {
        let mut router = self.clone();
        router.default_character = Some(character.into());
        router.character_temp_override = Arc::new(RwLock::new(None));
        router.character_search_override = Arc::new(RwLock::new(None));
        router
    }

    fn effective_character<'a>(&'a self, character: &'a str) -> &'a str {
        if character.is_empty() {
            self.default_character.as_deref().unwrap_or("")
        } else {
            character
        }
    }

/// 角色专属主路由解析：
    /// 仅对"角色正在说话"的对话任务（spoken，排除 `chat_partner` 与显式 `companion_*`）
    /// 解析 `companion_<char>`；非发言任务（cognition / memory / judge / textops 等）
    /// 保持共享标准任务/档位路由，避免强制拆分所有路由。
    fn character_primary_route<'a>(
        &self,
        view: &'a RouterView<'_>,
        task: &str,
        character: &str,
    ) -> Option<&'a str> {
        if !view.enable_routing_matrix()
            || task == "chat_partner"
            || task.starts_with("companion_")
            || !super::task_catalog::find(task).is_some_and(|spec| spec.spoken)
        {
            return None;
        }
        let character = self.effective_character(character);
        if character.is_empty() {
            return None;
        }
        view.task_providers()
            .get_key_value(&format!("companion_{character}"))
            .map(|(k, _)| k.as_str())
    }

    fn route_candidates_in<'a>(
        &self,
        view: &'a RouterView<'_>,
        task_type: &str,
        require_tools: bool,
        character: &str,
    ) -> Vec<RouteProvider<'a>> {
        let mut candidates = Vec::new();
        let effective_char = self.effective_character(character);
        let spoken_char_route = self.character_primary_route(view, task_type, effective_char);
        if let Some(key) = spoken_char_route {
            if let Some((route, provider)) = view.task_providers().get_key_value(key) {
                if view.task_providers().contains_key(task_type) && task_type != key {
                    static WARNED_SHADOWED: once_cell::sync::Lazy<std::sync::Mutex<HashSet<String>>> =
                        once_cell::sync::Lazy::new(|| std::sync::Mutex::new(HashSet::new()));
                    let sig = format!("{task_type}->{key}");
                    if WARNED_SHADOWED.lock().map(|mut s| s.insert(sig)).unwrap_or(false) {
                        tracing::warn!(
                            task = task_type,
                            resolved_route = route.as_str(),
                            model = provider.get_model(),
                            "Explicit spoken task route is shadowed by character primary route to keep character voice isolated"
                        );
                    }
                }
                candidates.push(RouteProvider::Task {
                    route: route.as_str(),
                    provider,
                });
            }
        }

        if let Some(provider) = self.override_provider_for(task_type) {
            candidates.push(RouteProvider::Override(provider));
        }

        if view.enable_routing_matrix() {
            for key in super::task_catalog::route_keys(task_type) {
                if key == crate::providers::base::TASK_DIALOGUE && spoken_char_route.is_some() {
                    continue;
                }
                if let Some((route, provider)) = view.task_providers().get_key_value(key) {
                    candidates.push(RouteProvider::Task {
                        route: route.as_str(),
                        provider,
                    });
                }
            }
            // 档位是"任务完全没配模型时的替代"，不是额外的兜底层：任务级（含 fallback
            // 链上的邻居）已有配置时不再叠加，避免同一个模型被当成两级候选重试一遍。
            if candidates.is_empty() || spoken_char_route.is_some() {
                if let Some((tier, provider)) = self.tier_route_in(view, task_type) {
                    candidates.push(RouteProvider::Tier { tier, provider });
                }
            }
        }

        if let Some(provider) = view.main_provider() {
            candidates.push(RouteProvider::Main(provider));
        }
        candidates.retain(|candidate| {
            let provider = candidate.provider();
            let profile = Target::provider(provider.as_ref()).profile();
            let supported = profile.allows(Feature::Chat) && (!require_tools ||
                (provider.supports_native_function_calling() && profile.allows(Feature::Tools)));
            if !supported {
                tracing::info!(
                    task = task_type,
                    character = effective_char,
                    route = candidate.route(),
                    model = candidate.provider().get_model(),
                    "Route candidate does not support the required model capabilities"
                );
            }
            supported
        });
        candidates
    }

    /// 诊断接口：返回某角色在指定任务上的首选中标路由与完整隔离候选链（供 Inspector 观测）。
    pub fn resolved_route_info(&self, task_type: &str, character_id: &str) -> serde_json::Value {
        let view = self.active_view();
        let effective_char = self.effective_character(character_id);
        let candidates = self.route_candidates_in(&view, task_type, false, effective_char);
        let chain: Vec<serde_json::Value> = candidates
            .iter()
            .map(|c| {
                json!({
                    "route": c.route(),
                    "source": c.source(),
                    "model": c.provider().get_model(),
                })
            })
            .collect();
        let primary = chain.first().cloned().unwrap_or(serde_json::Value::Null);
        json!({
            "task_type": task_type,
            "character_id": effective_char,
            "primary": primary,
            "fallback_chain": chain,
        })
    }

    fn record_route_attempt(
        &self,
        task_type: &str,
        candidate: &RouteProvider<'_>,
        character_id: &str,
    ) {
        crate::brain::coding_event_log::current_record(
            "model_route_attempt",
            json!({
                "task_type": task_type,
                "character_id": character_id,
                "resolved_route": candidate.route(),
                "source": candidate.source(),
                "model": candidate.provider().get_model(),
            }),
        );
        tracing::info!(
            task = task_type,
            character = character_id,
            resolved_route = candidate.route(),
            source = candidate.source(),
            model = candidate.provider().get_model(),
            prompt_contract = task_type,
            "Model route resolved"
        );
        if let Some(handle) = self.app_handle.read().as_ref() {
            let _ = handle.emit(
                "chat:route_resolved",
                json!({
                    "task_type": task_type,
                    "character_id": character_id,
                    "resolved_route": candidate.route(),
                    "source": candidate.source(),
                    "model": candidate.provider().get_model(),
                    "prompt_contract": task_type,
                }),
            );
        }
    }

    fn route_success(&self, candidate: &RouteProvider<'_>) {
        crate::brain::coding_event_log::current_record(
            "model_route_selected",
            json!({
                "resolved_route":candidate.route(),"source":candidate.source(),"model":candidate.provider().get_model(),
            }),
        );
        // 某 endpoint 成功返回即代表额度/余额已恢复，自动清除对应告警。
        let handle = self.app_handle.read().clone();
        super::quota_alerts::clear_quota_alert_for_endpoint_model(
            handle.as_ref(),
            candidate.provider().get_endpoint(),
            candidate.provider().get_model(),
        );
        // A successful main fallback must not paint a failed task provider green.
        if !matches!(candidate, RouteProvider::Main(_)) {
            self.emit_route_status(candidate.route(), "ok");
        }
    }

    async fn acquire_route_permit(
        &self,
        task_type: &str,
    ) -> VivianResult<Option<tokio::sync::OwnedSemaphorePermit>> {
        match self.get_semaphore(task_type) {
            Some(semaphore) if semaphore_for_task(task_type).0 == "environment" => {
                semaphore.try_acquire_owned().map(Some).map_err(|_| {
                    VivianError::Other(
                        "BACKGROUND_BUSY: optional environment request skipped".into(),
                    )
                })
            }
            Some(semaphore) => Ok(Some(semaphore.acquire_owned().await.map_err(|_| {
                VivianError::Provider("Provider concurrency queue closed".into())
            })?)),
            None => Ok(None),
        }
    }

    /// 两级公平并发控制：
    /// 1. 先申请该角色在该任务分组的私有配额（上限 `PER_CHARACTER_LANE_CAP`），
    ///    保证单个角色的慢请求不会抢光全局信号量、饿死其他角色大脑。
    /// 2. 再申请全局保护天花板配额（严格单向加锁顺序，杜绝死锁）。
    /// `environment` 分组保持全局非排队 `try_acquire_owned` 语义。
    async fn acquire_route_permit_for(
        &self,
        task_type: &str,
        character_id: &str,
    ) -> VivianResult<RoutePermit> {
        let (group, _) = semaphore_for_task(task_type);
        let char_permit = if !character_id.is_empty()
            && group != "environment"
            && group != "work_agent"
        {
            let char_sem = self.get_char_semaphore(character_id, group);
            Some(char_sem.acquire_owned().await.map_err(|_| {
                VivianError::Provider("Character concurrency queue closed".into())
            })?)
        } else {
            None
        };
        let global_permit = self.acquire_route_permit(task_type).await?;
        Ok(RoutePermit {
            _char_permit: char_permit,
            _global_permit: global_permit,
        })
    }

    async fn with_candidate_schema<T, F, Fut>(
        &self,
        provider: &Box<dyn BaseProvider>,
        schema: Option<serde_json::Value>,
        operation: F,
    ) -> VivianResult<T>
    where
        F: FnMut(Option<serde_json::Value>) -> Fut,
        Fut: std::future::Future<Output = VivianResult<T>>,
    {
        Box::pin(super::routing::with_candidate_schema(
            provider.as_ref(),
            &self.strict_broken,
            save_strict_broken_models,
            schema,
            operation,
        ))
        .await
    }

    fn route_failure(
        &self,
        task_type: &str,
        candidate: &RouteProvider<'_>,
        error: &VivianError,
        character_id: &str,
        has_next: bool,
    ) {
        let error_text = error.to_string();
        let error_kind = classify_llm_error_from_str(&error_text);
        // Keep diagnostics independent of toast cooldowns and omit raw provider payloads.
        let http_status = match error {
            VivianError::ProviderHttp { status, .. } => Some(*status),
            _ => None,
        };
        let first_output_timeout = matches!(
            error,
            VivianError::Timeout(reason) if reason == super::routing::FIRST_OUTPUT_TIMEOUT_MESSAGE
        );
        let request_issue = if error_text
            .contains("Model returned invalid JSON after schema downgrade")
        {
            Some("invalid_json")
        } else if error_text.contains("Model response failed local schema validation") {
            Some("schema_mismatch")
        } else if error_text.contains("Penalty is not enabled") {
            Some("unsupported_penalty")
        } else if error_text.contains("must be passed back")
            && (error_text.contains("reasoning_text") || error_text.contains("reasoning_content"))
        {
            Some("missing_tool_reasoning")
        } else {
            None
        };
        tracing::warn!(
            task_type,
            character_id,
            resolved_route = candidate.route(),
            model = %candidate.provider().get_model(),
            error_code = error.code(),
            error_kind = ?error_kind,
            http_status,
            request_issue,
            first_output_timeout,
            will_fallback = has_next,
            "model_route_failed"
        );
        if super::quota_alerts::is_quota_error(&error_kind) {
            let handle = self.app_handle.read().clone();
            super::quota_alerts::record_quota_failure(
                handle.as_ref(),
                candidate.provider().get_endpoint(),
                candidate.provider().get_model(),
                candidate.route(),
                &error_kind,
            );
        }
        crate::brain::coding_event_log::current_record(
            "model_route_failed",
            json!({
                "task_type":task_type,"character_id":character_id,"resolved_route":candidate.route(),"model":candidate.provider().get_model(),
                "error":error_text,"will_fallback":has_next,
            }),
        );
        self.emit_route_status(task_type, "error");
        if candidate.route() != task_type && !matches!(candidate, RouteProvider::Main(_)) {
            self.emit_route_status(candidate.route(), "error");
        }
        if has_next {
            self.emit_route_fallback(task_type, &error_text, character_id);
        }
    }

    fn first_output_limit(task_type: &str, has_fallback: bool) -> std::time::Duration {
        // 仅在还有候选时快速回退。最后一个候选仍受总请求预算和首字上限约束。
        if has_fallback && task_type == crate::providers::base::TASK_DIALOGUE {
            std::time::Duration::from_secs(12)
        } else {
            super::routing::FIRST_OUTPUT_TIMEOUT
        }
    }

    // Only log schema-defined paths. Unexpected property names come from model output.
    fn schema_diagnostic(reason: &str) -> (String, &'static str) {
        let (path, detail) = reason.split_once(": ").unwrap_or(("$", ""));
        let mut path = path.to_owned();
        let issue = if let Some(key) = detail
            .strip_prefix("缺少必填参数 `")
            .and_then(|s| s.strip_suffix('`'))
        {
            path.push('.');
            path.push_str(key);
            "missing_required"
        } else if detail.starts_with("不允许额外参数") {
            "unexpected_property"
        } else if detail.contains("enum") {
            "enum"
        } else if detail.contains("类型") {
            "type"
        } else {
            "constraint"
        };
        let safe = path
            .chars()
            .take(160)
            .map(|c| {
                if c.is_ascii_alphanumeric() || "$._-[]".contains(c) {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        (safe, issue)
    }

    /// Strip a single outer Markdown code fence (` ```json ... ``` ` or ` ``` ... ``` `)
    /// only when the entire trimmed payload is that fenced block (no surrounding prose).
    fn strip_json_fence(text: &str) -> &str {
        let s = text.trim();
        let Some(rest) = s.strip_prefix("```") else {
            return s;
        };
        let Some((header, body)) = rest.split_once('\n') else {
            return s;
        };
        let lang = header.trim();
        if !lang.is_empty() && !lang.eq_ignore_ascii_case("json") {
            return s;
        }
        let Some(inner) = body.strip_suffix("```") else {
            return s;
        };
        inner.trim()
    }

    fn validate_downgrade(schema: &serde_json::Value, text: &str) -> VivianResult<String> {
        let cleaned = Self::strip_json_fence(text);
        let value = serde_json::from_str(cleaned).map_err(|err| {
            tracing::warn!(
                category = ?err.classify(),
                line = err.line(),
                column = err.column(),
                "invalid_json_after_downgrade"
            );
            VivianError::Provider("Model returned invalid JSON after schema downgrade".into())
        })?;
        crate::tools::custom_tools::validate_schema_value(schema, &value, "$", 0)
            .map_err(|reason| {
                let (path, issue) = Self::schema_diagnostic(&reason);
                tracing::warn!(%path, issue, "schema_validation_failed");
                VivianError::Provider("Model response failed local schema validation".into())
            })?;
        Ok(cleaned.to_string())
    }

    /// Only buffer a downgraded JSON answer. No invalid JSON is exposed as a
    /// partial success. Native tool deltas remain subject to the tool executor.
    fn validate_downgraded_stream(mut source: mpsc::Receiver<StreamEvent>) -> mpsc::Receiver<StreamEvent> {
        let Some(schema) = super::routing::downgraded_schema() else { return source };
        let (tx, rx) = mpsc::channel(32);
        tokio::spawn(async move {
            let mut text = String::new();
            let mut tool = false;
            loop {
                let event = tokio::select! {
                    _ = tx.closed() => return,
                    event = source.recv() => event,
                };
                match &event {
                    Some(StreamEvent::Text { content }) if !tool => {
                        if text.len() + content.len() > 4 * 1024 * 1024 {
                            let _ = tx.send(StreamEvent::Error { message: "JSON response too large".into() }).await;
                            return;
                        }
                        text.push_str(content);
                        continue;
                    }
                    Some(StreamEvent::ToolCallDelta { .. }) if !tool => {
                        tool = true;
                        if !text.is_empty() && tx.send(StreamEvent::Text { content: std::mem::take(&mut text) }).await.is_err() {
                            return;
                        }
                    }
                    None | Some(StreamEvent::Done { .. }) if !tool => {
                        let cleaned = match Self::validate_downgrade(&schema, &text) {
                            Ok(cleaned) => cleaned,
                            Err(error) => {
                                let _ = tx.send(StreamEvent::Error { message: error.to_string() }).await;
                                return;
                            }
                        };
                        text.clear();
                        if tx.send(StreamEvent::Text { content: cleaned }).await.is_err() { return; }
                    }
                    _ => {}
                }
                let Some(event) = event else { return };
                let terminal = matches!(event, StreamEvent::Done { .. } | StreamEvent::Error { .. });
                if tx.send(event).await.is_err() || terminal { return; }
            }
        });
        rx
    }

    async fn with_candidate_stream<F, Fut>(
        &self,
        task_type: &str,
        has_fallback: bool,
        provider: &dyn BaseProvider,
        schema: Option<serde_json::Value>,
        mut open: F,
    ) -> VivianResult<mpsc::Receiver<StreamEvent>>
    where
        F: FnMut(Option<serde_json::Value>) -> Fut,
        Fut: std::future::Future<Output = VivianResult<mpsc::Receiver<StreamEvent>>>,
    {
        Box::pin(super::routing::with_candidate_stream_timeout(
            provider,
            &self.strict_broken,
            save_strict_broken_models,
            schema,
            Self::first_output_limit(task_type, has_fallback),
            |schema| {
                let pending = open(schema);
                async move { pending.await.map(Self::validate_downgraded_stream) }
            },
        ))
        .await
    }

    fn request_candidates<'a>(
        &self, view: &'a RouterView<'_>, task: &str, character: &str,
        messages: &[ChatMessage], tools: bool, streaming: bool,
    ) -> Vec<RouteProvider<'a>> {
        let mut candidates = self.route_candidates_in(view, task, tools, character);
        let images = messages.iter().any(|m| m.images.as_ref().is_some_and(|v| !v.is_empty()));
        let system = messages.iter().any(|m| m.role == "system");
        let mut seen = HashSet::new();
        candidates.retain(|candidate| {
            let provider = candidate.provider();
            let profile = Target::provider(provider.as_ref()).profile();
            let compatible = (!streaming || profile.allows(Feature::Streaming))
                && (!streaming || !tools || profile.allows(Feature::StreamingTools))
                && (!images || profile.allows(Feature::Vision))
                && (!system || profile.allows(Feature::System));
            if !compatible {
                return false;
            }
            let key = (
                provider.compatibility_protocol().trim().to_ascii_lowercase(),
                provider.get_endpoint().trim().trim_end_matches('/').to_string(),
                provider.get_model().trim().to_string(),
            );
            if key.1.is_empty() && key.2.is_empty() {
                true
            } else {
                seen.insert(key)
            }
        });
        candidates
    }

    async fn query_with_fallback(
        &self,
        task_type: &str,
        messages: Vec<ChatMessage>,
        json_schema: Option<serde_json::Value>,
        character_id: &str,
    ) -> VivianResult<String> {
        Self::log_llm_request(task_type, &messages, &[]);
        let effective_char = self.effective_character(character_id);
        let _permit = self
            .acquire_route_permit_for(task_type, effective_char)
            .await?;
        let view = self.active_view();
        let candidates = self.request_candidates(&view, task_type, effective_char, &messages, false, false);
        let mut last_error = VivianError::Provider("没有可用的提供商".into());
        let mut endpoint = String::new();
        for (index, candidate) in candidates.iter().enumerate() {
            let provider = candidate.provider();
            self.record_route_attempt(task_type, candidate, effective_char);
            endpoint = provider.get_endpoint().to_string();
            // companion 的非流式调用也要有单次上限：拥挤的上游不设限时会把一整轮
            // 对话拖到一分半才降级，用户看到的就是"卡死不回复"。上限取 20 秒，
            // 足够正常生成一段口语回复，又能在真正挂死时及时切换候选。
            let attempt_deadline = (task_type == crate::providers::base::TASK_DIALOGUE)
                .then(|| tokio::time::Instant::now() + std::time::Duration::from_secs(20));
            let result = self
                .with_candidate_schema(provider, json_schema.clone(), |schema| {
                    let messages = candidate_messages(&messages);
                    async move {
                        let call = provider.call_chat_with_search(
                            messages,
                            ProviderCallOptions::current()
                                .enable_search
                                .unwrap_or_else(|| self.is_enable_search()),
                            schema,
                        );
                        let mut text = match attempt_deadline {
                            Some(deadline) => tokio::time::timeout_at(deadline, call)
                                .await
                                .map_err(|_| VivianError::Timeout(
                                    super::routing::FIRST_OUTPUT_TIMEOUT_MESSAGE.into(),
                                ))?,
                            None => call.await,
                        }?;
                        if let Some(schema) = super::routing::downgraded_schema() {
                            text = Self::validate_downgrade(&schema, &text)?;
                        }
                        Ok(text)
                    }
                })
                .await;
            match result {
                Ok(content) => {
                    Self::log_text_response(task_type, &content);
                    self.route_success(candidate);
                    return Ok(content);
                }
                Err(error) => {
                    let failover = crate::providers::transport::may_failover(&error)
                        && (Target::provider(provider.as_ref()).stateless() || !super::compatibility::can_failover(&error));
                    self.route_failure(
                        task_type,
                        candidate,
                        &error,
                        effective_char,
                        failover && index + 1 < candidates.len(),
                    );
                    last_error = error;
                    if !failover {
                        break;
                    }
                }
            }
        }
        self.emit_llm_error_toast(task_type, &last_error.to_string(), &endpoint, effective_char);
        Err(last_error)
    }

    #[cfg(test)]
    async fn query_stream(
        &self,
        task_type: &str,
        messages: Vec<ChatMessage>,
        json_schema: Option<serde_json::Value>,
        character_id: &str,
        usage_tag: &str,
    ) -> VivianResult<mpsc::Receiver<StreamEvent>> {
        self.query_stream_reserved(task_type, messages, json_schema, character_id, usage_tag, None)
            .await
    }

    async fn query_stream_reserved(
        &self,
        task_type: &str,
        messages: Vec<ChatMessage>,
        json_schema: Option<serde_json::Value>,
        character_id: &str,
        usage_tag: &str,
        ambient_reservation: Option<usage_store::AmbientReservation>,
    ) -> VivianResult<mpsc::Receiver<StreamEvent>> {
        Self::log_llm_request(task_type, &messages, &[]);
        let effective_char = self.effective_character(character_id);
        let permit = self
            .acquire_route_permit_for(task_type, effective_char)
            .await?;
        let view = self.active_view();
        let candidates = self.request_candidates(&view, task_type, effective_char, &messages, false, true);
        let mut last_error = VivianError::Provider("没有可用的流式提供商".into());
        let mut endpoint = String::new();
        for (index, candidate) in candidates.iter().enumerate() {
            let provider = candidate.provider();
            self.record_route_attempt(task_type, candidate, effective_char);
            endpoint = provider.get_endpoint().to_string();
            let result = self
                .with_candidate_stream(task_type, index + 1 < candidates.len(), provider.as_ref(), json_schema.clone(), |schema| {
                    provider.call_stream_chat(candidate_messages(&messages), schema)
                })
                .await;
            match result {
                Ok(source) => {
                    self.route_success(candidate);
                    return Ok(Self::hold_route_stream_permit(
                        source,
                        permit,
                        provider.get_model().to_string(),
                        usage_tag.to_string(),
                        task_type.to_string(),
                        effective_char.to_string(),
                        ambient_reservation,
                    ));
                }
                Err(error) => {
                    let failover = crate::providers::transport::may_failover(&error)
                        && (Target::provider(provider.as_ref()).stateless() || !super::compatibility::can_failover(&error));
                    self.route_failure(
                        task_type,
                        candidate,
                        &error,
                        effective_char,
                        failover && index + 1 < candidates.len(),
                    );
                    last_error = error;
                    if !failover {
                        break;
                    }
                }
            }
        }
        self.emit_llm_error_toast(task_type, &last_error.to_string(), &endpoint, effective_char);
        Err(last_error)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn hold_text_stream_permit(
        source: mpsc::Receiver<StreamEvent>,
        permit: Option<tokio::sync::OwnedSemaphorePermit>,
        model: String,
        usage_tag: String,
        route: String,
    ) -> mpsc::Receiver<StreamEvent> {
        Self::hold_route_stream_permit(
            source,
            RoutePermit {
                _char_permit: None,
                _global_permit: permit,
            },
            model,
            usage_tag,
            route,
            String::new(),
            None,
        )
    }

    fn hold_route_stream_permit(
        mut source: mpsc::Receiver<StreamEvent>,
        permit: RoutePermit,
        model: String,
        usage_tag: String,
        route: String,
        character_id: String,
        mut ambient_reservation: Option<usage_store::AmbientReservation>,
    ) -> mpsc::Receiver<StreamEvent> {
        let (tx, rx) = mpsc::channel(32);
        let timing = crate::voice_diagnostics::capture_chat();
        tokio::spawn(async move {
            let mut first_text = true;
            let _permit = permit;
            let mut usage = usage_store::StreamUsageAccumulator::default();
            let mut content_bytes = 0usize;
            let mut content_hash = 0xcbf29ce484222325u64;
            let mut outcome = "completed";
            loop {
                let event = tokio::select! {
                    _ = tx.closed() => { outcome = "consumer_closed"; break; },
                    event = source.recv() => event,
                };
                let Some(event) = event else {
                    break;
                };
                if let StreamEvent::Text { content } = &event {
                    let spoken = super::task_catalog::find(&route).is_some_and(|spec| spec.spoken);
                    if first_text && spoken && !content.is_empty() {
                        first_text = false;
                        if let Some(timing) = &timing { timing.mark("provider_first_text"); }
                    }
                    content_bytes += content.len();
                    for byte in content.bytes() {
                        content_hash ^= byte as u64;
                        content_hash = content_hash.wrapping_mul(0x100000001b3);
                    }
                }
                if matches!(&event, StreamEvent::Error { .. }) {
                    outcome = "provider_error";
                }
                if let StreamEvent::Usage {
                    input_tokens,
                    output_tokens,
                    cache_read_tokens,
                    cache_write_tokens,
                } = &event
                {
                    usage.observe(
                        *input_tokens,
                        *output_tokens,
                        *cache_read_tokens,
                        *cache_write_tokens,
                    );
                }
                if tx.send(event).await.is_err() {
                    outcome = "consumer_closed";
                    break;
                }
            }
            tracing::debug!("[LLM-IO] <<< stream task={} character={} usage_tag={} model={} outcome={} content_bytes={} content_hash={:016x}",
                route, character_id, usage_tag, model, outcome, content_bytes, content_hash);
            let char_opt = (!character_id.is_empty()).then_some(character_id.as_str());
            usage.record_with_character(Some(&usage_tag), Some(&route), char_opt, &model);
            if let Some(reservation) = ambient_reservation.take() {
                if outcome == "completed" {
                    reservation.complete();
                }
            }
        });
        rx
    }

    // ========================================================================
    // 原生 function calling 路径
    // ========================================================================
    //
    // 当 provider 支持 `bind_tools` + `invoke`（覆盖了 trait 默认实现）时，
    // 调用方可走结构化路径，避免在 prompt 里注入工具列表 + 解析 JSON 字符串。
    //
    // 路由顺序与 `query_with_fallback` 一致：task_providers → main_provider
    // 失败时按 fallback 链回退到主 API（带 toast 通知）。

    /// 当前任务路由目标是否支持原生 function calling
    ///
    /// 调用方应在调用 `query_with_tools` 前先检测，以决定走原生路径还是文本路径。
    /// 注意：返回 true 仅表示 provider 实现了 `bind_tools` / `invoke`，
    /// 实际是否走原生路径还需 config 开关 `enable_native_function_calling` 配合。
    pub fn supports_native_function_calling(&self, task_type: &str) -> bool {
        let view = self.active_view();
        !self.route_candidates_in(&view, task_type, true, "").is_empty()
    }

    pub fn supports_structured_output(&self) -> bool {
        let view = self.active_view();
        self.route_candidates_in(&view, crate::providers::base::TASK_DIALOGUE, false, "").iter().any(|candidate| {
            let provider = candidate.provider();
            let profile = Target::provider(provider.as_ref()).profile();
            (provider.supports_structured_output() && profile.allows(Feature::StructuredOutput))
                || (provider.supports_json_mode() && profile.allows(Feature::JsonMode))
        })
    }

    // ========================================================================
    // 统一 LLMRequest 接口
    // -----------------------------------------------------------------------
    // 把 task_type / messages / tools / stream / enable_search 参数收在单一
    // LLMRequest 结构里，Brain 无需关心底层是 Responses API /
    // Chat Completions / Anthropic Messages / Gemini GenerateContent。
    //
    // 内部转调 query_with_fallback / query_stream / query_with_tools /
    // query_stream_with_tools，这四个方法仍是其它调用方的入口。
    // ========================================================================

    /// 统一文本生成入口(无工具)
    ///
    /// 根据 `request.stream` 转调 `query_with_fallback` 或 `query_stream`。
    /// 所有请求参数通过 task-local 作用域传递，并发调用之间互不污染。
    /// Optional small decision route. No configured route means callers use their
    /// existing rule or task-specific LLM path; we do not spend a main-chat call.
    pub async fn choose_simple(
        &self,
        state: serde_json::Value,
        instructions: &str,
        choices: &[(&str, &str)],
        character_id: &str,
    ) -> Option<String> {
        let (jev_decision, has_simple_judge) = {
            let view = self.active_view();
            (
                view.jev_decision(),
                view.enable_routing_matrix() && view.task_providers().contains_key("simple_judge"),
            )
        };
        if let Some(jev) = jev_decision {
            match jev.choose(state, instructions, choices).await {
                Ok(choice) => {
                    let handle = self.app_handle.read().clone();
                    super::quota_alerts::clear_quota_alert_for_endpoint_model(
                        handle.as_ref(),
                        jev.endpoint(),
                        jev.model(),
                    );
                    self.emit_route_status("simple_judge", "ok");
                    tracing::debug!(
                        "[simple_judge] Jev choice={} confidence={:.3}",
                        choice.choice,
                        choice.confidence,
                    );
                    return Some(choice.choice);
                }
                Err(e) => {
                    let err_text = e.to_string();
                    let error_kind = classify_llm_error_from_str(&err_text);
                    if super::quota_alerts::is_quota_error(&error_kind) {
                        let handle = self.app_handle.read().clone();
                        super::quota_alerts::record_quota_failure(
                            handle.as_ref(),
                            jev.endpoint(),
                            jev.model(),
                            "simple_judge",
                            &error_kind,
                        );
                    }
                    tracing::warn!("[simple_judge] Jev failed: {err_text}");
                    self.emit_route_status("simple_judge", "error");
                    return None;
                }
            }
        }
        if !has_simple_judge {
            return None;
        }
        let options: serde_json::Map<String, serde_json::Value> = choices
            .iter()
            .map(|(name, description)| ((*name).to_owned(), json!(description)))
            .collect();
        let messages = vec![
            ChatMessage::system("You make one small decision. Return only JSON with one key, choice. The choice must exactly match an option key."),
            ChatMessage::user(format!("Instructions: {instructions}\nOptions: {}\nState: {state}", json!(options))),
        ];
        match self
            .generate(
                LLMRequest::new("simple_judge", messages)
                    .with_character_id(character_id.to_owned())
                    .with_temperature(0.0)
                    .with_max_tokens(64),
            )
            .await
        {
            Ok(reply) => {
                let value = reply.find('{').and_then(|start| {
                    reply
                        .rfind('}')
                        .filter(|end| *end >= start)
                        .and_then(|end| {
                            serde_json::from_str::<serde_json::Value>(&reply[start..=end]).ok()
                        })
                });
                let choice = value
                    .as_ref()
                    .and_then(|v| v.get("choice"))
                    .and_then(|v| v.as_str())?;
                choices
                    .iter()
                    .any(|(name, _)| *name == choice)
                    .then(|| choice.to_owned())
            }
            Err(e) => {
                tracing::warn!("[simple_judge] LLM failed: {e}");
                None
            }
        }
    }

    pub async fn choose_simple_for(
        &self, task_type: &str, state: serde_json::Value, instructions: &str,
        choices: &[(&str, &str)], character_id: &str,
    ) -> Option<String> {
        if self.has_task_provider(task_type) {
            return None;
        }
        let contract = super::task_catalog::find(task_type)
            .map(super::task_catalog::prompt)
            .unwrap_or_default();
        self.choose_simple(
            state,
            &format!("{contract}\n{instructions}"),
            choices,
            character_id,
        )
        .await
    }

    /// Batch independent yes/no judgments. Values are probabilities of `true`.
    /// Returns None when the route is unconfigured or the response is invalid.
    pub async fn judge_noul_batch(
        &self,
        state: serde_json::Value,
        questions: &[(&str, &str, &str, &str)],
        character_id: &str,
    ) -> Option<HashMap<String, f64>> {
        if questions.is_empty() {
            return Some(HashMap::new());
        }
        let (jev_decision, has_simple_judge) = {
            let view = self.active_view();
            (
                view.jev_decision(),
                view.enable_routing_matrix() && view.task_providers().contains_key("simple_judge"),
            )
        };
        if let Some(jev) = jev_decision {
            return match jev.noul_batch(state, questions).await {
                Ok(answers) => {
                    let handle = self.app_handle.read().clone();
                    super::quota_alerts::clear_quota_alert_for_endpoint_model(
                        handle.as_ref(),
                        jev.endpoint(),
                        jev.model(),
                    );
                    self.emit_route_status("simple_judge", "ok");
                    Some(answers)
                }
                Err(e) => {
                    let err_text = e.to_string();
                    let error_kind = classify_llm_error_from_str(&err_text);
                    if super::quota_alerts::is_quota_error(&error_kind) {
                        let handle = self.app_handle.read().clone();
                        super::quota_alerts::record_quota_failure(
                            handle.as_ref(),
                            jev.endpoint(),
                            jev.model(),
                            "simple_judge",
                            &error_kind,
                        );
                    }
                    tracing::warn!("[simple_judge] Jev batch failed: {err_text}");
                    self.emit_route_status("simple_judge", "error");
                    None
                }
            };
        }
        if !has_simple_judge {
            return None;
        }
        let definitions: serde_json::Map<String, serde_json::Value> = questions
            .iter()
            .map(|(key, instruction, yes, no)| {
                (
                    (*key).to_owned(),
                    json!({
                        "question": instruction, "true": yes, "false": no
                    }),
                )
            })
            .collect();
        let messages = vec![
            ChatMessage::system("Answer independent yes/no questions. Return only a JSON object mapping every question key to the probability (0 to 1) that its true criterion holds. No prose."),
            ChatMessage::user(format!("Questions: {}\nState: {state}", json!(definitions))),
        ];
        let reply = self
            .generate(
                LLMRequest::new("simple_judge", messages)
                    .with_character_id(character_id.to_owned())
                    .with_temperature(0.0)
                    .with_max_tokens((questions.len() as u32 * 12 + 32).min(512)),
            )
            .await
            .ok()?;
        let start = reply.find('{')?;
        let end = reply.rfind('}')?;
        let values: serde_json::Value = serde_json::from_str(reply.get(start..=end)?).ok()?;
        let mut answers = HashMap::new();
        for (key, _, _, _) in questions {
            let probability = values.get(*key)?.as_f64()?;
            if !probability.is_finite() || !(0.0..=1.0).contains(&probability) {
                return None;
            }
            answers.insert((*key).to_owned(), probability);
        }
        Some(answers)
    }


    /// Mixed Choice + Score route for emotion classification. A normal chat
    /// provider keeps using the existing emotion_analysis prompt as fallback.
    pub async fn classify_emotion_simple(
        &self,
        text: &str,
        labels: &[&str],
    ) -> Option<(String, f64)> {
        if self.has_task_provider("emotion_analysis") { return None; }
        let jev = self.active_view().jev_decision()?;
        match jev.classify_emotion(text, labels).await {
            Ok(result) => {
                let handle = self.app_handle.read().clone();
                super::quota_alerts::clear_quota_alert_for_endpoint_model(
                    handle.as_ref(),
                    jev.endpoint(),
                    jev.model(),
                );
                self.emit_route_status("simple_judge", "ok");
                Some(result)
            }
            Err(e) => {
                let err_text = e.to_string();
                let error_kind = classify_llm_error_from_str(&err_text);
                if super::quota_alerts::is_quota_error(&error_kind) {
                    let handle = self.app_handle.read().clone();
                    super::quota_alerts::record_quota_failure(
                        handle.as_ref(),
                        jev.endpoint(),
                        jev.model(),
                        "simple_judge",
                        &error_kind,
                    );
                }
                tracing::warn!("[simple_judge] Jev emotion classification failed: {err_text}");
                self.emit_route_status("simple_judge", "error");
                None
            }
        }
    }

    pub async fn generate(&self, request: LLMRequest) -> VivianResult<String> {
        let info = crate::brain::coding_event_capture::request_info(&request);
        crate::brain::coding_event_capture::response(
            info,
            super::routing::limit_repairs(self.generate_observed(request)),
            |text| json!({"chars":text.chars().count()}),
        )
        .await
    }
    async fn generate_observed(&self, mut request: LLMRequest) -> VivianResult<String> {
        let reservation = self.prepare_request(&mut request)?;
        Self::repair_request_history(&mut request);
        let options = self.call_options(&request);
        let usage_tag = request
            .usage_tag
            .clone()
            .unwrap_or_else(|| request.task_type.clone());
        let LLMRequest {
            task_type,
            messages,
            stream,
            tools,
            json_schema,
            character_id,
            ..
        } = request;
        // tools 非空应走 generate_with_tools,这里防御性检查
        if !tools.is_empty() {
            return Err(VivianError::Provider(
                "generate() 不支持 tools 非空,请用 generate_with_tools()".to_string(),
            ));
        }
        let effective_schema = json_schema.clone();
        let char_id = character_id.as_deref().unwrap_or("");
        let result = usage_store::with_context_for_character(
            &usage_tag,
            &task_type,
            char_id,
            scope_provider_call(options, async {
                if stream {
                    // 流式:累积所有 chunk 返回完整文本
                    let mut rx = self
                        .query_stream_reserved(
                            &task_type,
                            messages,
                            effective_schema,
                            char_id,
                            &usage_tag,
                            reservation,
                        )
                        .await?;
                    let mut buf = String::new();
                    let mut web_sources = Vec::new();
                    while let Some(event) = rx.recv().await {
                        match event {
                            StreamEvent::Text { content } => buf.push_str(&content),
                            StreamEvent::WebSources { sources } => web_sources.extend(sources),
                            StreamEvent::Error { message } => {
                                return Err(VivianError::Provider(format!(
                                    "流式响应中断: {}",
                                    message
                                )));
                            }
                            _ => {}
                        }
                    }
                    Ok(crate::providers::web_citations::attach(&buf, &web_sources))
                } else {
                    let output = self
                        .query_with_fallback(&task_type, messages, effective_schema, char_id)
                        .await?;
                    if let Some(reservation) = reservation {
                        reservation.complete();
                    }
                    Ok(output)
                }
            }),
        )
        .await;
        result
    }

    /// 统一流式文本生成入口(无工具)
    ///
    /// 返回 chunk Receiver,调用方自行累积。
    pub async fn generate_stream(
        &self,
        request: LLMRequest,
    ) -> VivianResult<mpsc::Receiver<StreamEvent>> {
        let info = crate::brain::coding_event_capture::request_info(&request);
        crate::brain::coding_event_capture::stream(info, super::routing::limit_repairs(self.generate_stream_observed(request)))
            .await
    }
    async fn generate_stream_observed(
        &self,
        mut request: LLMRequest,
    ) -> VivianResult<tokio::sync::mpsc::Receiver<StreamEvent>> {
        let reservation = self.prepare_request(&mut request)?;
        Self::repair_request_history(&mut request);
        let options = self.call_options(&request);
        let usage_tag = request
            .usage_tag
            .clone()
            .unwrap_or_else(|| request.task_type.clone());
        let LLMRequest {
            task_type,
            messages,
            tools,
            json_schema,
            stream: _,
            character_id,
            ..
        } = request;
        if !tools.is_empty() {
            return Err(VivianError::Provider(
                "generate_stream() 不支持 tools 非空,请用 generate_stream_with_tools()".to_string(),
            ));
        }
        let effective_schema = json_schema.clone();
        let rx = scope_provider_call(
            options,
            self.query_stream_reserved(
                &task_type,
                messages,
                effective_schema,
                character_id.as_deref().unwrap_or(""),
                &usage_tag,
                reservation,
            ),
        )
        .await;
        rx
    }

    /// 统一工具调用入口(原生 function calling 非流式)
    ///
    /// 内部转调 `query_with_tools`。调用方应先通过 `supports_native_function_calling`
    /// 确认 provider 支持,否则应回退到文本路径。
    pub async fn generate_with_tools(&self, request: LLMRequest) -> VivianResult<ChatResponse> {
        let info = crate::brain::coding_event_capture::request_info(&request);
        crate::brain::coding_event_capture::response(info, super::routing::limit_repairs(self.generate_with_tools_observed(request)), |response| json!({
            "chars":response.content.chars().count(),"usage":response.raw.get("usage"),"reported_model":response.raw.get("model"),"finish_reason":response.finish_reason,
            "tool_calls":response.tool_calls.iter().map(|c|json!({"call_id":c.id,"name":c.name})).collect::<Vec<_>>(),
        })).await
    }
    async fn generate_with_tools_observed(
        &self,
        mut request: LLMRequest,
    ) -> VivianResult<ChatResponse> {
        let reservation = self.prepare_request(&mut request)?;
        Self::repair_request_history(&mut request);
        let options = self.call_options(&request);
        let usage_tag = request
            .usage_tag
            .clone()
            .unwrap_or_else(|| request.task_type.clone());
        let LLMRequest {
            task_type,
            messages,
            tools,
            json_schema: _,
            stream: _,
            character_id,
            ..
        } = request;
        let char_id = character_id.as_deref().unwrap_or("");
        let result = usage_store::with_context_for_character(
            &usage_tag,
            &task_type,
            char_id,
            scope_provider_call(
                options,
                self.query_with_tools(&task_type, messages, tools, char_id),
            ),
        )
        .await;
        if result.is_ok() {
            if let Some(reservation) = reservation {
                reservation.complete();
            }
        }
        result
    }

    /// 统一工具调用入口(原生 function calling 流式)
    ///
    /// 返回 StreamEvent Receiver,调用方按事件类型累积文本/工具调用。
    pub async fn generate_stream_with_tools(
        &self,
        request: LLMRequest,
    ) -> VivianResult<mpsc::Receiver<StreamEvent>> {
        let info = crate::brain::coding_event_capture::request_info(&request);
        crate::brain::coding_event_capture::stream(
            info,
            super::routing::limit_repairs(self.generate_stream_with_tools_observed(request)),
        )
        .await
    }
    async fn generate_stream_with_tools_observed(
        &self,
        mut request: LLMRequest,
    ) -> VivianResult<tokio::sync::mpsc::Receiver<crate::providers::base::StreamEvent>> {
        let reservation = self.prepare_request(&mut request)?;
        Self::repair_request_history(&mut request);
        let options = self.call_options(&request);
        let usage_tag = request
            .usage_tag
            .clone()
            .unwrap_or_else(|| request.task_type.clone());
        let LLMRequest {
            task_type,
            messages,
            tools,
            json_schema: _,
            stream: _,
            character_id,
            ..
        } = request;
        let rx = scope_provider_call(
            options,
            self.query_stream_with_tools_reserved(
                &task_type,
                messages,
                tools,
                character_id.as_deref().unwrap_or(""),
                &usage_tag,
                reservation,
            ),
        )
        .await;
        rx
    }

    pub(crate) fn ambient_available(&self) -> bool {
        usage_store::ambient_available(
            self.ambient_daily_tokens.load(std::sync::atomic::Ordering::Relaxed),
            self.ambient_hourly_calls.load(std::sync::atomic::Ordering::Relaxed),
        )
    }

    fn prepare_request(&self, request: &mut LLMRequest) -> VivianResult<Option<usage_store::AmbientReservation>> {
        if request.character_id.as_deref().is_none_or(str::is_empty){request.character_id=self.default_character.clone();}
        if crate::companion_quiet::blocks_route(&request.task_type) {
            return Err(VivianError::Provider("陪伴侧发言已因勿扰模式暂停".into()));
        }
        if let Some(spec) = super::task_catalog::find(&request.task_type) {
            let prompt = super::task_catalog::prompt(spec);
            if !request.messages.iter().any(|message| message.role == "system" && message.content == prompt) {
                request.messages.insert(0, ChatMessage::system(prompt));
            }
        } else if !self.has_task_provider(&request.task_type)
            || !request.messages.iter().any(|message| message.role == "system" && !message.content.trim().is_empty()) {
            return Err(VivianError::Config(format!(
                "Unknown task route '{}': use a registered task, or configure a custom route with explicit system instructions",
                request.task_type)));
        }
        // Provider 级 instructions 一律不发：陪伴框架由 CompanionPrompt 每轮自己带，
        // 私有任务（work agent / memory / judge / textops …）各有自己的 [TASK CONTRACT]。
        // 这条对**所有** task 生效，不只是 fallback——因此 provider 级预设在整个应用里
        // 都不会送达，`factory.rs` 也就不再构建它。
        request.include_framework_instructions = Some(false);
        super::user_identity::personalize(request);
        if request.task_type == crate::providers::base::TASK_DIALOGUE
            || request.usage_tag.as_deref() == Some("current_thought") {
            use crate::utils::token_estimate::{estimate_messages_tokens, estimate_tokens};
            let messages = estimate_messages_tokens(&request.messages);
            let tools = request.tools.iter().map(|tool|
                estimate_tokens(&serde_json::to_string(tool).unwrap_or_default())).sum::<usize>();
            let schema = request.json_schema.as_ref().map_or(0, |v| estimate_tokens(&v.to_string()));
            tracing::debug!(tag = request.usage_tag.as_deref().unwrap_or(&request.task_type),
                messages, tools, schema, total = messages + tools + schema,
                "Estimated request tokens before provider serialization");
        }
        let mut reservation = None;
        let tag = request.usage_tag.as_deref().unwrap_or(&request.task_type);
        if let Some(cap) = usage_store::ambient_output_limit(tag) {
            let output = request.max_tokens_override.unwrap_or(cap).min(cap);
            let input = crate::utils::token_estimate::estimate_messages_tokens(&request.messages);
            let schema = request.json_schema.as_ref().map_or(0, |value|
                crate::utils::token_estimate::estimate_tokens(&value.to_string()));
            let limit = self.ambient_daily_tokens.load(std::sync::atomic::Ordering::Relaxed);
            let hourly_cap = self.ambient_hourly_calls.load(std::sync::atomic::Ordering::Relaxed);
            let Some(guard) = usage_store::reserve_ambient(
                tag,
                (input + schema) as u64 + u64::from(output),
                limit,
                hourly_cap,
            ) else {
                tracing::debug!(tag, input, output, limit, hourly_cap, "Ambient request deferred by budget");
                return Err(VivianError::Provider("后台陪伴预算不足或已达小时上限".into()));
            };
            reservation = Some(guard);
            request.max_tokens_override = Some(output);
        }
        Ok(reservation)
    }

    /// 四个请求入口统一治理历史，文本收尾请求也可能携带此前的工具调用。
    fn repair_request_history(request: &mut LLMRequest) {
        let repairs = super::tool_history::repair_tool_history(&mut request.messages);
        if repairs != super::tool_history::RepairStats::default() {
            tracing::warn!(task = %request.task_type, ?repairs, "已修复请求中的工具历史结构");
        }
    }

    /// 设置工作智能体模型覆盖（reasoning 热切换）
    ///
    /// 由命令层用 `create_task_provider` 构建 provider 后传入；`None` 清除覆盖。
    pub fn set_reasoning_override(&self, provider: Option<Box<dyn BaseProvider>>) {
        if provider.is_none() {
            *self.work_reasoning.write() = None;
        }
        *self.reasoning_override.write() = provider.map(Arc::new);
        tracing::info!("[ModelRouter] 工作智能体模型覆盖已更新");
    }

    /// 根据工作智能体模型配置构建 provider 并设为覆盖（reasoning 热切换）
    ///
    /// 由命令层在用户切换工作模型时调用，复用路由矩阵的 provider 构建链路
    /// （共享 client_cache，确保国内/代理分流与缓存命中一致）。
    pub fn set_work_model_override(
        &self,
        task_config: &TaskRouteConfig,
        config: &AppConfig,
    ) -> VivianResult<()> {
        // 用户填写的预算优先；未填写时使用编程默认预算。
        let mut cfg = task_config.clone();
        cfg.send_max_tokens = Some(cfg.send_max_tokens.unwrap_or(true));
        cfg.max_tokens = cfg.max_tokens.or_else(|| {
            Some(crate::providers::factory::work_model_default_max_tokens(
                &cfg.provider_type,
                &cfg.endpoint,
            ))
        });
        match create_task_provider(&cfg, config, &self.client_cache) {
            Ok(provider) => {
                // 工作智能体请求省略 temperature（服务端默认）：
                // 编程任务要确定性，且推理模型对非默认温度敏感
                provider.set_omit_temperature(cfg.send_temperature.is_none());
                tracing::info!(
                    "[ModelRouter] 工作智能体模型 {} 已切换 {} @ {}",
                    task_config.model,
                    task_config.provider_type,
                    task_config.endpoint
                );
                *self.work_reasoning.write() = task_config.reasoning;
                self.set_reasoning_override(Some(provider));
                Ok(())
            }
            Err(e) => {
                tracing::warn!("[ModelRouter] 构建工作智能体 provider 失败: {}", e);
                Err(e)
            }
        }
    }

    /// Bind one work run to its session model without changing the global picker.
    pub(crate) fn for_work_model(&self, route: &TaskRouteConfig, config: &AppConfig) -> VivianResult<Self> {
        let mut scoped = self.clone();
        scoped.reasoning_override = Arc::new(RwLock::new(None));
        scoped.work_reasoning = Arc::new(RwLock::new(None));
        scoped.set_work_model_override(route, config)?;
        Ok(scoped)
    }

    /// 取 reasoning 任务的运行时覆盖 provider（owned Arc）
    ///
    /// 仅返回用户显式切换的工作模型；未覆盖时返回 None（调用方回退默认路由）。
    pub fn reasoning_override_provider(&self) -> Option<Arc<Box<dyn BaseProvider>>> {
        self.reasoning_override.read().clone()
    }

    /// 解析指定任务是否命中工作智能体覆盖
    ///
    /// 只有工作智能体自己的任务类型（`TASK_WORK_AGENT`）才使用覆盖模型；
    /// 陪伴对话即使因携带工具定义升级成 `reasoning` 也不夺权，
    /// 因此该 provider 的 `omit_temperature` 不会落到角色台词上。
    fn override_provider_for(&self, task_type: &str) -> Option<Arc<Box<dyn BaseProvider>>> {
        if task_type == TASK_WORK_AGENT {
            self.reasoning_override.read().clone()
        } else {
            None
        }
    }

    /// 解析任务的当前 provider（按路由顺序：角色专属 → 任务/档位 → 角色认知兜底 → main）
    /// Configured model label; fallback may use a different model.
    pub fn dialogue_model_name(&self, task_type: &str) -> String {
        let view = self.active_view();
        self.route_candidates_in(&view, task_type, false, "")
            .first()
            .map(|c| c.provider().get_model().to_string())
            .unwrap_or_default()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn resolve_provider(&self, task_type: &str) -> Option<&Box<dyn BaseProvider>> {
        let view = RouterView::Direct(self);
        if let Some(key) = self.character_primary_route(&view, task_type, "") {
            return self.task_providers.get(key);
        }
        if self.enable_routing_matrix {
            for key in super::task_catalog::route_keys(task_type) {
                if let Some(provider) = self.task_providers.get(key) {
                    return Some(provider);
                }
            }
            if let Some((_, provider)) = self.tier_route(task_type) {
                return Some(provider);
            }
        }
        self.main_provider.as_ref().as_ref()
    }

    /// 任务所属档位的 provider（未配置档位时 None）。
    #[cfg_attr(not(test), allow(dead_code))]
    fn tier_route(&self, task_type: &str) -> Option<(&str, &Box<dyn BaseProvider>)> {
        let tier = super::task_catalog::tier_of(task_type)?;
        self.tier_providers
            .get_key_value(tier)
            .map(|(key, provider)| (key.as_str(), provider))
    }

    fn tier_route_in<'a>(
        &self,
        view: &'a RouterView<'_>,
        task_type: &str,
    ) -> Option<(&'a str, &'a Box<dyn BaseProvider>)> {
        let tier = super::task_catalog::tier_of(task_type)?;
        view.tier_providers()
            .get_key_value(tier)
            .map(|(key, provider)| (key.as_str(), provider))
    }

    /// 带原生 function calling 的对话查询
    async fn query_with_tools(
        &self,
        task_type: &str,
        messages: Vec<ChatMessage>,
        tools: Vec<ToolDefinition>,
        character_id: &str,
    ) -> VivianResult<ChatResponse> {
        Self::log_llm_request(task_type, &messages, &tools);
        let effective_char = self.effective_character(character_id);
        let _permit = self
            .acquire_route_permit_for(task_type, effective_char)
            .await?;
        let view = self.active_view();
        let candidates = self.request_candidates(&view, task_type, effective_char, &messages, true, false);
        let mut last_error =
            VivianError::NotImplemented(format!("任务 {task_type} 没有支持工具调用的 provider"));
        let mut endpoint = String::new();
        for (index, candidate) in candidates.iter().enumerate() {
            let provider = candidate.provider();
            self.record_route_attempt(task_type, candidate, effective_char);
            endpoint = provider.get_endpoint().to_string();
            let result = self
                .with_candidate_schema(provider, ProviderCallOptions::current_json_schema(), |_| {
                    let messages = candidate_messages(&messages);
                    let tools = tools.clone();
                    async move {
                        let mut response = Self::invoke_with_tools(provider, messages, tools).await?;
                        if let Some(schema) = super::routing::downgraded_schema().filter(|_| !response.has_tool_calls()) {
                            response.content = Self::validate_downgrade(&schema, &response.content)?;
                        }
                        Ok(response)
                    }
                })
                .await;
            match result {
                Ok(response) => {
                    Self::log_llm_response(task_type, &response);
                    self.route_success(candidate);
                    return Ok(response);
                }
                Err(error) => {
                    let failover = crate::providers::transport::may_failover(&error)
                        && (Target::provider(provider.as_ref()).stateless() || !super::compatibility::can_failover(&error));
                    self.route_failure(
                        task_type,
                        candidate,
                        &error,
                        effective_char,
                        failover && index + 1 < candidates.len(),
                    );
                    last_error = error;
                    if !failover {
                        break;
                    }
                }
            }
        }
        self.emit_llm_error_toast(task_type, &last_error.to_string(), &endpoint, effective_char);
        Err(last_error)
    }

    /// 内部辅助：bind_tools + invoke 的两步组合
    async fn invoke_with_tools(
        provider: &Box<dyn BaseProvider>,
        messages: Vec<ChatMessage>,
        tools: Vec<ToolDefinition>,
    ) -> VivianResult<ChatResponse> {
        let result = if tools.is_empty() {
            // 无工具时直接调用 invoke（provider 会回退到 call_chat）
            provider.invoke(messages).await
        } else {
            let bound = provider.bind_tools(tools)?;
            bound.invoke(messages).await
        };
        // 用量采集：从原始响应解析 usage 并按模型累计
        if let Ok(resp) = &result {
            Self::record_usage_from_raw(provider.get_model(), &resp.raw);
        }
        result
    }

    /// 从非流式原始响应解析 usage 并计入全局用量存储。
    ///
    /// 兼容 OpenAI（prompt_tokens/completion_tokens）、Anthropic
    /// （input_tokens/output_tokens）与缓存字段；无 usage 的响应跳过。
    fn record_usage_from_raw(model: &str, raw: &serde_json::Value) {
        crate::providers::base::record_response_usage(model, raw);
    }

    fn log_text_response(task_type: &str, content: &str) {
        tracing::debug!(
            "[LLM-IO] <<< task={} content_bytes={} content_hash={:016x}",
            task_type,
            content.len(),
            crate::utils::fnv1a_64(content),
        );
    }

    /// LLM 请求/响应日志辅助函数
    fn log_llm_request(task_type: &str, messages: &[ChatMessage], tools: &[ToolDefinition]) {
        match task_type { "dialogue" => crate::voice_diagnostics::mark_chat("companion_provider_request"),
            "simple_judge" => crate::voice_diagnostics::mark_chat("intent_provider_request"), _ => {} }
        let tool_names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        let lines: Vec<String> = messages
            .iter()
            .enumerate()
            .map(|(i, m)| {
                format!(
                    "  [{}] role={} bytes={} hash={:016x} images={} tool_calls={}",
                    i,
                    m.role,
                    m.content.len(),
                    crate::utils::fnv1a_64(&m.content),
                    m.images.as_ref().map_or(0, Vec::len),
                    m.tool_calls.as_ref().map_or(0, Vec::len),
                )
            })
            .collect();
        tracing::debug!(
            "[LLM-IO] >>> task={} msg_count={} tools=[{}]\n{}",
            task_type,
            messages.len(),
            tool_names.join(", "),
            lines.join("\n")
        );
    }

    /// LLM 非流式响应日志辅助函数
    fn log_llm_response(task_type: &str, resp: &ChatResponse) {
        let tool_names: Vec<&str> = resp.tool_calls.iter().map(|tc| tc.name.as_str()).collect();
        tracing::debug!(
            "[LLM-IO] <<< task={} finish_reason={:?} content_bytes={} content_hash={:016x} tools=[{}]",
            task_type,
            resp.finish_reason,
            resp.content.len(),
            crate::utils::fnv1a_64(&resp.content),
            tool_names.join(", ")
        );
    }

    /// 带原生 function calling 的流式对话查询
    #[cfg(test)]
    async fn query_stream_with_tools(
        &self,
        task_type: &str,
        messages: Vec<ChatMessage>,
        tools: Vec<ToolDefinition>,
        character_id: &str,
        usage_tag: &str,
    ) -> VivianResult<mpsc::Receiver<StreamEvent>> {
        self.query_stream_with_tools_reserved(task_type, messages, tools, character_id, usage_tag, None)
            .await
    }

    async fn query_stream_with_tools_reserved(
        &self,
        task_type: &str,
        messages: Vec<ChatMessage>,
        tools: Vec<ToolDefinition>,
        character_id: &str,
        usage_tag: &str,
        ambient_reservation: Option<usage_store::AmbientReservation>,
    ) -> VivianResult<mpsc::Receiver<StreamEvent>> {
        Self::log_llm_request(task_type, &messages, &tools);
        let effective_char = self.effective_character(character_id);
        let permit = self
            .acquire_route_permit_for(task_type, effective_char)
            .await?;
        let view = self.active_view();
        let candidates = self.request_candidates(&view, task_type, effective_char, &messages, true, true);
        let mut last_error = VivianError::NotImplemented(format!(
            "任务 {task_type} 没有支持流式工具调用的 provider"
        ));
        let mut endpoint = String::new();
        for (index, candidate) in candidates.iter().enumerate() {
            let provider = candidate.provider();
            self.record_route_attempt(task_type, candidate, effective_char);
            endpoint = provider.get_endpoint().to_string();
            let result = self
                .with_candidate_stream(task_type, index + 1 < candidates.len(), provider.as_ref(), ProviderCallOptions::current_json_schema(), |_| {
                    provider.stream_with_tools(candidate_messages(&messages), tools.clone())
                })
                .await;
            match result {
                Ok(source) => {
                    self.route_success(candidate);
                    return Ok(Self::hold_route_stream_permit(
                        source,
                        permit,
                        provider.get_model().to_string(),
                        usage_tag.to_string(),
                        task_type.to_string(),
                        effective_char.to_string(),
                        ambient_reservation,
                    ));
                }
                Err(error) => {
                    let failover = crate::providers::transport::may_failover(&error)
                        && (Target::provider(provider.as_ref()).stateless() || !super::compatibility::can_failover(&error));
                    self.route_failure(
                        task_type,
                        candidate,
                        &error,
                        effective_char,
                        failover && index + 1 < candidates.len(),
                    );
                    last_error = error;
                    if !failover {
                        break;
                    }
                }
            }
        }
        self.emit_llm_error_toast(task_type, &last_error.to_string(), &endpoint, effective_char);
        Err(last_error)
    }
}

#[cfg(test)]
mod conversational_penalty_tests {
    use super::is_conversational_task;

    /// 惩罚参数只应注入"角色正在说话"的任务。
    ///
    /// 正例与 `generation.rs::build_chat_request` 注入响应 Schema 的集合一致
    /// ——`reasoning` 是携带工具定义时由 `companion` 升级而来。
    #[test]
    fn only_spoken_output_tasks_get_penalties() {
        for task in [
            crate::providers::base::TASK_DIALOGUE,
            "chat_partner",
            "pet_reaction",
        ] {
            assert!(is_conversational_task(task), "{task} 应注入采样惩罚");
        }
    }

    /// 反例守卫：结构化抽取与工作智能体任务绝不能拿到惩罚参数。
    ///
    /// - `work_agent`：编程任务要确定性，惩罚只会让代码措辞发散
    /// - `reflection` / `consolidation` / `memory` / `auto_extract`：输出是 JSON，
    ///   抑制重复没有收益，反而可能扰动字段复现的稳定性
    /// - `emotion_analysis` / `inner_monologue`：短分类输出，同样无收益
    #[test]
    fn structured_and_work_tasks_are_excluded() {
        for task in [
            "work_agent",
            "reasoning",
            "vision_describe",
            "context_compress",
            "reflection",
            "consolidation",
            "memory",
            "auto_extract",
            "inner_monologue",
            "emotion_analysis",
            "translation",
            "query_rewrite",
            "farewell",
        ] {
            assert!(!is_conversational_task(task), "{task} 不应注入采样惩罚");
        }
    }
}

#[cfg(test)]
mod route_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct MockProvider {
        model: &'static str,
        events: Vec<StreamEvent>,
        calls: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl BaseProvider for MockProvider {
        async fn call_chat(&self, _: Vec<ChatMessage>) -> VivianResult<String> {
            Ok(self.model.into())
        }
        async fn call_stream_chat(
            &self,
            _: Vec<ChatMessage>,
            _: Option<serde_json::Value>,
        ) -> VivianResult<mpsc::Receiver<StreamEvent>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let (tx, rx) = mpsc::channel(16);
            for event in &self.events {
                tx.send(event.clone()).await.unwrap();
            }
            Ok(rx)
        }
        fn get_model(&self) -> &str {
            self.model
        }
        fn get_circuit_breaker_stats(&self) -> serde_json::Value {
            json!({})
        }
    }

    fn router(
        primary: Vec<StreamEvent>,
        fallback: Vec<StreamEvent>,
    ) -> (ModelRouter, Arc<AtomicUsize>) {
        let mut router = ModelRouter::new(&AppConfig::default()).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        router.main_provider = Arc::new(Some(Box::new(MockProvider {
            model: "fallback",
            events: fallback,
            calls: calls.clone(),
        })));
        router.task_providers = Arc::new(HashMap::from([(
            crate::providers::base::TASK_DIALOGUE.into(),
            Box::new(MockProvider {
                model: "primary",
                events: primary,
                calls: Arc::new(AtomicUsize::new(0)),
            }) as Box<dyn BaseProvider>,
        )]));
        router.enable_routing_matrix = true;
        router.strict_broken = Arc::new(RwLock::new(HashSet::new()));
        (router, calls)
    }

    #[test]
    fn companion_missing_route_uses_main_and_explicit_route_wins() {
        let (mut router, _) = router(vec![], vec![]);
        let task = crate::providers::base::TASK_DIALOGUE;
        router.task_providers = Arc::new(HashMap::new());
        assert_eq!(
            router.resolve_provider(task).unwrap().get_model(),
            "fallback"
        );
        router.task_providers = Arc::new(HashMap::from([(
            task.into(),
            Box::new(MockProvider {
                model: "character",
                events: vec![],
                calls: Arc::new(AtomicUsize::new(0)),
            }) as Box<dyn BaseProvider>,
        )]));
        assert_eq!(
            router.resolve_provider(task).unwrap().get_model(),
            "character"
        );
    }

    #[tokio::test]
    async fn downgraded_stream_includes_contract_and_validates_split_json() {
        let (router, _) = router(vec![], vec![]);
        let view = router.active_view();
        let provider = view.main_provider().unwrap();
        let contract = json!({"type":"object","required":["thought"]});
        let mut stream = router
            .with_candidate_stream(
                "inner_monologue",
                false,
                provider.as_ref(),
                Some(contract.clone()),
                |schema| {
                    let messages = candidate_messages(&[ChatMessage::user("think")]);
                    let contract = contract.clone();
                    async move {
                        if schema.is_some() {
                            assert_eq!(messages.len(), 1);
                            return Err(VivianError::ProviderHttp {
                                status: 400,
                                message: "invalid schema".into(),
                                retry_after_secs: None,
                            });
                        }
                        assert!(messages[0].content.ends_with(&contract.to_string()));
                        let (tx, rx) = mpsc::channel(3);
                        for part in [r#"{"thought":"#, r#""ok"}"#] {
                            tx.try_send(StreamEvent::Text {
                                content: part.into(),
                            })
                            .unwrap();
                        }
                        tx.try_send(StreamEvent::Done {
                            finish_reason: None,
                        })
                        .unwrap();
                        Ok(rx)
                    }
                },
            )
            .await
            .unwrap();
        assert!(
            matches!(stream.recv().await, Some(StreamEvent::Text { content }) if content == r#"{"thought":"ok"}"#)
        );
        assert!(matches!(
            stream.recv().await,
            Some(StreamEvent::Done { .. })
        ));
    }

    #[test]
    fn schema_failures_are_diagnosable_without_echoing_output_or_noisy_background_toasts() {
        let schema = json!({"properties":{"claims":{"items":{"required":["verdict"]}}}});
        let reason = crate::tools::custom_tools::validate_schema_value(
            &schema,
            &json!({"claims":[{}]}),
            "$",
            0,
        )
        .unwrap_err();
        assert_eq!(
            ModelRouter::schema_diagnostic(&reason),
            ("$.claims[0].verdict".into(), "missing_required")
        );
        assert_eq!(
            ModelRouter::schema_diagnostic("$: 不允许额外参数 `private`"),
            ("$".into(), "unexpected_property")
        );
        for task in ["inner_monologue", "faithfulness"] {
            assert!(ModelRouter::quiet_background_error(
                task,
                &LlmErrorKind::Unknown
            ));
            assert!(!ModelRouter::quiet_background_error(
                task,
                &LlmErrorKind::InvalidApiKey
            ));
            assert!(!ModelRouter::quiet_background_error(
                task,
                &LlmErrorKind::InsufficientBalance
            ));
        }
        assert!(!ModelRouter::quiet_background_error(
            "dialogue",
            &LlmErrorKind::Unknown
        ));
    }

    #[test]
    fn downgraded_json_unwraps_clean_markdown_fence_but_rejects_prose() {
        let schema = json!({"type":"object","required":["ok"],"properties":{"ok":{"type":"boolean"}}});
        assert_eq!(
            ModelRouter::validate_downgrade(&schema, "```json\n{\"ok\":true}\n```").unwrap(),
            r#"{"ok":true}"#
        );
        assert_eq!(
            ModelRouter::validate_downgrade(&schema, "```\n{\"ok\":false}\n```").unwrap(),
            r#"{"ok":false}"#
        );
        for invalid in [
            "Here you go:\n```json\n{\"ok\":true}\n```",
            "```yaml\n{\"ok\":true}\n```",
            "```json\n{\"ok\":true}\n```\nextra",
            "```json\n{}\n```",
        ] {
            assert!(ModelRouter::validate_downgrade(&schema, invalid).is_err(), "{invalid}");
        }
    }

    #[tokio::test]
    async fn compatibility_downgrade_rejects_malformed_and_incomplete_json() {
        let schema = json!({"type":"object","required":["ok"],"properties":{"ok":{"type":"boolean"}}});
        assert!(ModelRouter::validate_downgrade(&schema,r#"{"ok":true}"#).is_ok());
        for invalid in ["plain text","{}",r#"{"ok":"true"}"#] {
            assert!(ModelRouter::validate_downgrade(&schema,invalid).is_err());
        }
        let (router,_) = router(vec![],vec![]);
        let view = router.active_view();
        let provider = view.main_provider().unwrap();
        let result = router.with_candidate_stream("dialogue",false,provider.as_ref(),Some(schema),|schema|{
            async move {
                if schema.is_some() {
                    return Err(VivianError::ProviderHttp{status:400,message:"unsupported responseSchema".into(),retry_after_secs:None});
                }
                let (tx,rx) = mpsc::channel(2);
                tx.try_send(StreamEvent::Text{content:"{}".into()}).unwrap();
                tx.try_send(StreamEvent::Done{finish_reason:None}).unwrap();
                Ok(rx)
            }
        }).await;
        assert!(matches!(result, Err(VivianError::Provider(message)) if message.contains("local schema validation")));
    }

    #[tokio::test]
    async fn early_stream_error_falls_back_but_late_error_never_replays_generation() {
        let error = StreamEvent::Error {
            message: "upstream unavailable".into(),
        };
        let text = StreamEvent::Text {
            content: "你好😀".into(),
        };
        let (router, calls) = router(vec![error.clone()], vec![text.clone()]);
        let mut rx = router
            .query_stream(crate::providers::base::TASK_DIALOGUE, vec![], None, "", "test")
            .await
            .unwrap();
        assert!(
            matches!(rx.recv().await, Some(StreamEvent::Text { content }) if content == "你好😀")
        );
        assert!(rx.recv().await.is_none());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let (router, calls) = self::router(vec![text, error], vec![]);
        let mut rx = router
            .query_stream(crate::providers::base::TASK_DIALOGUE, vec![], None, "", "test")
            .await
            .unwrap();
        assert!(matches!(rx.recv().await, Some(StreamEvent::Text { .. })));
        assert!(matches!(rx.recv().await, Some(StreamEvent::Error { .. })));
        assert!(rx.recv().await.is_none());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn metadata_only_route_falls_back_and_replays_only_the_winning_usage() {
        let usage = StreamEvent::Usage {
            input_tokens: 2,
            output_tokens: 1,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
        };
        let primary = vec![
            usage.clone(),
            StreamEvent::ToolCallDelta {
                index: 0, id: Some("call-id".into()), name: None, arguments_delta: None,
            },
            StreamEvent::Text { content: " \n".into() },
            StreamEvent::Done { finish_reason: None },
        ];
        let fallback = vec![usage, StreamEvent::Text { content: "ok".into() }];
        let (router, calls) = router(primary, fallback);
        let mut rx = router
            .query_stream(crate::providers::base::TASK_DIALOGUE, vec![], None, "", "test")
            .await
            .unwrap();
        assert!(matches!(rx.recv().await, Some(StreamEvent::Usage { .. })));
        assert!(matches!(rx.recv().await, Some(StreamEvent::Text { content }) if content == "ok"));
        assert!(rx.recv().await.is_none());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn strict_downgrade_is_local_to_actual_candidate_and_clears_outer_schema() {
        let (router, _) = router(vec![], vec![]);
        let provider = router.main_provider.as_ref().as_ref().unwrap();
        let schema = json!({"type":"object"});
        let mut attempts = 0;
        scope_provider_call(
            ProviderCallOptions {
                json_schema: Some(Arc::new(schema.clone())),
                ..Default::default()
            },
            router.with_candidate_schema(provider, Some(schema), |_| {
                attempts += 1;
                let attempt = attempts;
                async move {
                    if attempt == 1 {
                        assert!(ProviderCallOptions::current_json_schema().is_some());
                        Err(VivianError::ProviderHttp {
                            status: 400,
                            message: "unsupported responseSchema".into(),
                            retry_after_secs: None,
                        })
                    } else {
                        assert!(ProviderCallOptions::current_json_schema().is_none());
                        Ok(())
                    }
                }
            }),
        )
        .await
        .unwrap();
        assert_eq!(attempts, 2);
        assert!(router.strict_broken.read().contains("fallback"));
        assert!(!router.strict_broken.read().contains("primary"));
    }

    #[tokio::test]
    async fn stalled_stream_cancellation_releases_concurrency_slot_immediately() {
        let semaphore = Arc::new(Semaphore::new(1));
        let permit = semaphore.clone().acquire_owned().await.unwrap();
        let (tx, source) = mpsc::channel(1);
        let rx = ModelRouter::hold_text_stream_permit(
            source,
            Some(permit),
            "test".into(),
            "test".into(),
            "test".into(),
        );
        drop(rx);
        tokio::time::timeout(std::time::Duration::from_secs(1), tx.closed())
            .await
            .unwrap();
        let _permit = tokio::time::timeout(std::time::Duration::from_secs(1), semaphore.acquire())
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn environment_requests_have_an_isolated_nonqueueing_budget() {
        let router = ModelRouter::new(&AppConfig::default()).unwrap();
        assert!(!Arc::ptr_eq(
            &router.get_semaphore("environment_judge").unwrap(),
            &router.get_semaphore("emotion_analysis").unwrap()
        ));
        let _environment = router
            .acquire_route_permit("environment_judge")
            .await
            .unwrap()
            .unwrap();
        assert!(router
            .acquire_route_permit("bystander_judge")
            .await
            .is_err());
        for task in ["emotion_analysis", "intent_judge", "dialogue", "reasoning"] {
            let _foreground = tokio::time::timeout(
                std::time::Duration::from_millis(250),
                router.acquire_route_permit(task),
            )
            .await
            .unwrap()
            .unwrap();
        }
    }

    #[tokio::test]
    async fn invalid_schema_does_not_poison_model_capability_cache() {
        let (router, _) = router(vec![], vec![]);
        let provider = router.main_provider.as_ref().as_ref().unwrap();
        let mut attempts = 0;
        router
            .with_candidate_schema(provider, Some(json!({"type":"object"})), |_| {
                attempts += 1;
                std::future::ready(if attempts == 1 {
                    Err(VivianError::ProviderHttp {
                        status: 400,
                        message: "invalid schema: missing required field".into(),
                        retry_after_secs: None,
                    })
                } else {
                    Ok(())
                })
            })
            .await
            .unwrap();
        assert_eq!(attempts, 2);
        assert!(router.strict_broken.read().is_empty());
    }
}


#[cfg(test)]
mod task_contract_tests {
    use super::*;
    use parking_lot::Mutex;

    #[test]
    fn only_companion_with_a_backup_uses_the_short_deadline() {
        let normal = super::super::routing::FIRST_OUTPUT_TIMEOUT;
        assert!(ModelRouter::first_output_limit("dialogue", true) < normal);
        assert_eq!(ModelRouter::first_output_limit("dialogue", false), normal);
        assert_eq!(ModelRouter::first_output_limit("computer_use", true), normal);
    }

    #[derive(Clone)]
    struct Probe {
        model: String,
        failed: bool,
        calls: Arc<Mutex<Vec<(String, Vec<ChatMessage>, Option<bool>)>>>,
    }
    impl Probe {
        fn record(&self, messages: Vec<ChatMessage>) -> VivianResult<String> {
            self.calls.lock().push((
                self.model.clone(),
                messages,
                ProviderCallOptions::current().include_framework_instructions,
            ));
            if self.failed {
                return Err(VivianError::Provider("upstream unavailable".into()));
            }
            Ok(self.model.clone())
        }
        fn stream(&self, messages: Vec<ChatMessage>) -> VivianResult<mpsc::Receiver<StreamEvent>> {
            let content = self.record(messages)?;
            let (tx, rx) = mpsc::channel(2);
            tx.try_send(StreamEvent::Text { content }).unwrap();
            tx.try_send(StreamEvent::Done {
                finish_reason: None,
            })
            .unwrap();
            Ok(rx)
        }
    }
    #[async_trait::async_trait]
    impl BaseProvider for Probe {
        async fn call_chat(&self, messages: Vec<ChatMessage>) -> VivianResult<String> {
            self.record(messages)
        }
        async fn call_stream_chat(
            &self,
            messages: Vec<ChatMessage>,
            _: Option<serde_json::Value>,
        ) -> VivianResult<mpsc::Receiver<StreamEvent>> {
            self.stream(messages)
        }
        async fn invoke(&self, messages: Vec<ChatMessage>) -> VivianResult<ChatResponse> {
            self.record(messages).map(ChatResponse::from_text)
        }
        async fn stream_with_tools(
            &self,
            messages: Vec<ChatMessage>,
            _: Vec<ToolDefinition>,
        ) -> VivianResult<mpsc::Receiver<StreamEvent>> {
            self.stream(messages)
        }
        fn bind_tools(&self, _: Vec<ToolDefinition>) -> VivianResult<Box<dyn BaseProvider>> {
            Ok(Box::new(self.clone()))
        }
        fn supports_native_function_calling(&self) -> bool {
            true
        }
        fn get_model(&self) -> &str {
            &self.model
        }
        fn get_circuit_breaker_stats(&self) -> serde_json::Value {
            json!({})
        }
    }
    fn fixture() -> (ModelRouter, Probe) {
        let mut router = ModelRouter::new(&AppConfig::default()).unwrap();
        let probe = Probe {
            model: "main".into(),
            failed: false,
            calls: Arc::new(Mutex::new(vec![])),
        };
        router.main_provider = Arc::new(Some(Box::new(probe.clone())));
        router.task_providers = Arc::new(
            super::super::task_catalog::tasks()
                .iter()
                .map(|spec| {
                    let mut provider = probe.clone();
                    provider.model = spec.id.clone();
                    (spec.id.clone(), Box::new(provider) as Box<dyn BaseProvider>)
                })
                .collect(),
        );
        router.enable_routing_matrix = true;
        (router, probe)
    }
    fn request(task: &str) -> LLMRequest {
        LLMRequest::new(
            task,
            vec![
                ChatMessage::system("Caller-specific output protocol"),
                ChatMessage::user("input"),
            ],
        ).with_usage_tag("routing_probe")
    }
    async fn drain(mut rx: mpsc::Receiver<StreamEvent>, expected: &str) {
        let mut text = String::new();
        while let Some(event) = rx.recv().await { if let StreamEvent::Text { content } = event { text.push_str(&content); } }
        assert_eq!(text, expected);
    }
    #[tokio::test]
    async fn compatibility_skips_only_incompatible_routes_for_the_requested_mode() {
        use super::super::compatibility::{set_overrides, Features, Support};
        let (mut router, mut provider) = fixture();
        provider.model = "test-capabilities-primary".into();
        let target = Target::provider(&provider);
        router.task_providers = Arc::new(HashMap::from([(
            "computer_use".into(), Box::new(provider.clone()) as Box<dyn BaseProvider>,
        )]));
        let tools = vec![ToolDefinition {
            name: "media_control".into(), description: "probe".into(), parameters: json!({"type":"object"}),
        }];
        let messages = vec![ChatMessage::user("test")];
        set_overrides(&target, Features::from([
            (Feature::StreamingTools, Support::Unsupported),
            (Feature::Vision, Support::Unsupported),
        ])).unwrap();
        let answer = router.query_with_tools("computer_use", messages.clone(), tools.clone(), "").await.unwrap();
        assert_eq!(answer.content, "test-capabilities-primary");
        drain(router.query_stream_with_tools("computer_use", messages.clone(), tools.clone(), "", "test")
            .await.unwrap(), "main").await;
        let image = ChatMessage::user_with_images("test", vec![Default::default()]);
        assert_eq!(router.query_with_fallback("computer_use", vec![image], None, "").await.unwrap(), "main");
        set_overrides(&target, Features::from([(Feature::Tools, Support::Unsupported)])).unwrap();
        assert!(router.supports_native_function_calling("computer_use"));
        assert_eq!(router.query_with_tools("computer_use", messages.clone(), tools, "").await.unwrap().content, "main");
        assert_eq!(router.query_with_fallback("computer_use", messages, None, "").await.unwrap(), "test-capabilities-primary");
        set_overrides(&target, Features::new()).unwrap();
    }

    #[tokio::test]
    async fn character_reply_routes_are_independent_in_all_transports() {
        let (mut router, probe) = fixture();
        for character in ["vivian","nana","deepseek","claude","chatgpt"] {
            let mut p = probe.clone();
            p.model = format!("companion_{character}");
            Arc::get_mut(&mut router.task_providers)
                .unwrap()
                .insert(p.model.clone(), Box::new(p));
        }
        for character in ["vivian","nana","deepseek","claude","chatgpt"] {
            let expected=format!("companion_{character}");
            let scoped=router.for_character(character);
            assert_eq!(scoped.generate(request("dialogue")).await.unwrap(),expected);
            drain(scoped.generate_stream(request("dialogue")).await.unwrap(),&expected).await;
            assert_eq!(scoped.generate_with_tools(request("dialogue")).await.unwrap().content,expected);
            drain(scoped.generate_stream_with_tools(request("dialogue")).await.unwrap(),&expected).await;
            assert_eq!(scoped.generate(request("pet_reaction")).await.unwrap(),expected);
            assert_eq!(scoped.generate(request("reasoning")).await.unwrap(),"reasoning");
            assert_eq!(scoped.generate(request("chat_partner")).await.unwrap(),"chat_partner");
        }
        assert_eq!(router.generate(request("dialogue")).await.unwrap(),"dialogue");
        assert_eq!(router.for_character("nana").generate(request("dialogue").with_character_id("vivian")).await.unwrap(),"companion_vivian");
    }
    #[tokio::test]
    async fn missing_character_route_uses_shared_fallback_without_borrowing_another_character() {
        let (mut router,probe)=fixture();
        Arc::get_mut(&mut router.task_providers).unwrap().remove("companion_nana");
        // 角色专属回复路由缺失时只用通用 companion 路由，不再借用另一个角色的模型。
        assert_eq!(router.for_character("nana").generate(request("dialogue")).await.unwrap(),"dialogue");
        // Keep the failing character route distinct from the main provider.
        // Identical protocol/endpoint/model triples intentionally run once.
        let mut failed = probe.clone();
        failed.model = "companion_vivian".into();
        failed.failed = true;
        Arc::get_mut(&mut router.task_providers).unwrap().insert("companion_vivian".into(),Box::new(failed));
        assert_eq!(router.for_character("vivian").generate(request("dialogue")).await.unwrap(),"main");
        let calls: Vec<_> = probe.calls.lock().iter().map(|call| call.0.clone()).collect();
        assert_eq!(calls, ["dialogue", "companion_vivian", "main"]);
        router.enable_routing_matrix=false;
        assert_eq!(router.for_character("vivian").generate(request("dialogue")).await.unwrap(),"main");
    }
    #[tokio::test]
    async fn every_task_reaches_its_provider_with_a_distinct_prompt_in_all_four_modes() {
        let (router, probe) = fixture();
        for spec in super::super::task_catalog::tasks().iter() {
            assert_eq!(router.generate(request(&spec.id)).await.unwrap(), spec.id);
            drain(
                router.generate_stream(request(&spec.id)).await.unwrap(),
                &spec.id,
            )
            .await;
            let tools = vec![ToolDefinition {
                name: "probe".into(),
                description: "test".into(),
                parameters: json!({"type":"object","properties":{}}),
            }];
            let mut req = request(&spec.id);
            req.tools = tools.clone();
            assert_eq!(
                router.generate_with_tools(req).await.unwrap().content,
                spec.id
            );
            let mut req = request(&spec.id);
            req.tools = tools;
            drain(
                router.generate_stream_with_tools(req).await.unwrap(),
                &spec.id,
            )
            .await;
        }
        let captures = probe.calls.lock();
        assert_eq!(captures.len(), super::super::task_catalog::tasks().len() * 4);
        for (model, messages, framework) in captures.iter() {
            assert_eq!(framework, &Some(false));
            let contract = super::super::task_catalog::prompt(
                super::super::task_catalog::find(model).unwrap(),
            );
            assert_eq!(messages[0].content, contract);
            assert_eq!(messages[1].content, "Caller-specific output protocol");
            assert_eq!(messages[2].content, "input");
        }
    }
    #[tokio::test]
    async fn inherited_routes_and_failed_providers_preserve_the_logical_task_prompt() {
        let (mut router, probe) = fixture();
        let mut memory = probe.clone(); memory.model = "memory".into();
        let mut companion = probe.clone(); companion.model = "dialogue".into(); companion.failed = true;
        router.task_providers = Arc::new(HashMap::from([
            ("memory".into(), Box::new(memory) as Box<dyn BaseProvider>),
            (
                "dialogue".into(),
                Box::new(companion) as Box<dyn BaseProvider>,
            ),
        ]));
        assert_eq!(router.generate(request("query_rewrite")).await.unwrap(), "memory");
        assert_eq!(router.generate(request("context_compress")).await.unwrap(), "memory");
        assert_eq!(router.generate(request("pet_reaction")).await.unwrap(), "main");
        let calls = probe.calls.lock();
        assert_eq!(calls.len(), 4);
        for (i, task) in [
            "query_rewrite",
            "context_compress",
            "pet_reaction",
            "pet_reaction",
        ]
        .iter()
        .enumerate()
        {
            assert_eq!(
                calls[i].1[0].content,
                super::super::task_catalog::prompt(super::super::task_catalog::find(task).unwrap())
            );
            assert_eq!(calls[i].2, Some(false));
        }
    }
    #[tokio::test]
    async fn disabled_matrix_uses_main_and_unknown_task_is_rejected() {
        let (mut router, probe) = fixture(); router.enable_routing_matrix = false;
        assert_eq!(router.generate(request("reflection")).await.unwrap(), "main");
        assert!(router.generate(request("refelction")).await.is_err());
        assert_eq!(probe.calls.lock().len(), 1);
    }
    #[tokio::test]
    async fn work_override_never_intercepts_companion_or_read_only_planning() {
        let (router, probe) = fixture();
        let mut work = probe.clone(); work.model = "work_override".into();
        router.set_reasoning_override(Some(Box::new(work)));
        assert_eq!(router.generate(request("work_agent")).await.unwrap(), "work_override");
        assert_eq!(router.generate(request("computer_use")).await.unwrap(), "computer_use");
        assert_eq!(router.generate(request("reasoning")).await.unwrap(), "reasoning");
        assert_eq!(router.generate(request("dialogue")).await.unwrap(), "dialogue");
        assert_eq!(router.generate(request("faithfulness")).await.unwrap(), "faithfulness");
        let captures = probe.calls.lock();
        for (i, task) in ["work_agent", "computer_use", "reasoning", "dialogue", "faithfulness"].iter().enumerate() {
            assert_eq!(captures[i].1[0].content, super::super::task_catalog::prompt(super::super::task_catalog::find(task).unwrap()));
        }
    }

    #[test]
    fn reasoning_tracks_the_selected_source_even_with_identical_ids() {
        let (mut router, probe) = fixture();
        let on = ReasoningPreference::on(None);
        let prefs = Arc::get_mut(&mut router.route_reasoning).unwrap();
        prefs.tiers.insert("memory".into(), on);
        prefs.tiers.insert("execution".into(), on);
        router.tier_providers = Arc::new(HashMap::from([
            ("memory".into(), Box::new(probe.clone()) as Box<dyn BaseProvider>),
            ("execution".into(), Box::new(probe) as Box<dyn BaseProvider>),
        ]));
        assert_eq!(router.call_options(&request("memory")).reasoning, Some(ReasoningPreference::AUTO));
        router.task_providers = Arc::new(HashMap::new());
        for task in ["memory", "query_rewrite", "reasoning"] {
            assert_eq!(router.call_options(&request(task)).reasoning, Some(on));
        }
    }

    #[tokio::test]
    async fn tier_takes_over_only_when_the_task_has_no_route_of_its_own() {
        let (mut router, probe) = fixture();
        let mut tier = probe.clone(); tier.model = "dialogue-tier".into();
        router.task_providers = Arc::new(HashMap::new());
        router.tier_providers = Arc::new(HashMap::from([(
            "dialogue".into(),
            Box::new(tier) as Box<dyn BaseProvider>,
        )]));
        assert_eq!(router.generate(request("dialogue")).await.unwrap(), "dialogue-tier");
        assert_eq!(router.generate(request("pet_reaction")).await.unwrap(), "dialogue-tier");
        // 其他档位的任务不该借用 dialogue 档
        assert_eq!(router.generate(request("memory")).await.unwrap(), "main");
    }

    #[tokio::test]
    async fn task_route_wins_over_its_tier_and_the_fallback_chain_precedes_it() {
        let (mut router, probe) = fixture();
        let mut companion = probe.clone(); companion.model = "companion-route".into();
        let mut tier = probe.clone(); tier.model = "dialogue-tier".into();
        router.task_providers = Arc::new(HashMap::from([(
            "dialogue".into(),
            Box::new(companion) as Box<dyn BaseProvider>,
        )]));
        router.tier_providers = Arc::new(HashMap::from([(
            "dialogue".into(),
            Box::new(tier) as Box<dyn BaseProvider>,
        )]));
        // 任务级覆盖优先
        assert_eq!(router.generate(request("dialogue")).await.unwrap(), "companion-route");
        // pet_reaction 自身没配，先走 fallback 链上的 companion，而不是档位
        assert_eq!(router.generate(request("pet_reaction")).await.unwrap(), "companion-route");
        assert_eq!(router.dialogue_model_name("pet_reaction"), "companion-route");
    }

    #[tokio::test]
    async fn explicit_specialist_configuration_prevents_generic_judge_shortcuts() {
        let (router, probe) = fixture();
        assert!(router.choose_simple_for("intent_judge", json!({}), "question", &[("yes", "yes"), ("no", "no")], "").await.is_none());
        assert!(router.classify_emotion_simple("input", &["neutral"]).await.is_none());
        assert!(probe.calls.lock().is_empty());
    }
}

#[cfg(test)]
mod multi_brain_isolation_tests {
    use super::*;
    use std::time::Duration;

    #[derive(Clone)]
    struct NamedStub {
        model: String,
        failed: bool,
    }

    impl NamedStub {
        fn ok(model: &str) -> Box<dyn BaseProvider> {
            Box::new(Self {
                model: model.to_string(),
                failed: false,
            })
        }

        fn failing(model: &str) -> Box<dyn BaseProvider> {
            Box::new(Self {
                model: model.to_string(),
                failed: true,
            })
        }
    }

    #[async_trait::async_trait]
    impl BaseProvider for NamedStub {
        async fn call_chat(&self, _: Vec<ChatMessage>) -> VivianResult<String> {
            if self.failed {
                return Err(VivianError::Provider(format!("{} unavailable", self.model)));
            }
            Ok(self.model.clone())
        }
        async fn call_stream_chat(
            &self,
            _: Vec<ChatMessage>,
            _: Option<serde_json::Value>,
        ) -> VivianResult<mpsc::Receiver<StreamEvent>> {
            if self.failed {
                return Err(VivianError::Provider(format!("{} unavailable", self.model)));
            }
            let (tx, rx) = mpsc::channel(4);
            let _ = tx
                .send(StreamEvent::Text {
                    content: self.model.clone(),
                })
                .await;
            let _ = tx
                .send(StreamEvent::Done {
                    finish_reason: None,
                })
                .await;
            Ok(rx)
        }
        fn get_model(&self) -> &str {
            &self.model
        }
        fn get_circuit_breaker_stats(&self) -> serde_json::Value {
            json!({})
        }
    }

    fn req(task: &str) -> LLMRequest {
        LLMRequest::new(
            task,
            vec![
                ChatMessage::system("Isolated brain test"),
                ChatMessage::user("hello"),
            ],
        ).with_usage_tag("routing_probe")
    }

    #[tokio::test]
    async fn independent_character_agents_share_non_spoken_routes_without_cross_borrowing_voices() {
        let mut root = ModelRouter::new(&AppConfig::default()).unwrap();
        root.enable_routing_matrix = true;
        root.main_provider = Arc::new(Some(NamedStub::ok("main-model")));
        root.tier_providers = Arc::new(HashMap::from([(
            "cognition".into(),
            NamedStub::ok("shared-cognition-tier"),
        )]));
        root.task_providers = Arc::new(HashMap::from([
            ("companion_claude".into(), NamedStub::ok("claude-sonnet")),
            ("companion_deepseek".into(), NamedStub::ok("deepseek-chat")),
            ("companion_vivian".into(), NamedStub::failing("vivian-down")),
        ]));

        let claude = root.for_character("claude");
        let deepseek = root.for_character("deepseek");
        let vivian = root.for_character("vivian");
        let nana = root.for_character("nana");

        // 1. 发言路由按角色严格隔离，绝不跨角色借用
        assert_eq!(claude.generate(req("dialogue")).await.unwrap(), "claude-sonnet");
        assert_eq!(deepseek.generate(req("dialogue")).await.unwrap(), "deepseek-chat");
        assert_eq!(vivian.generate(req("dialogue")).await.unwrap(), "main-model");
        assert_eq!(nana.generate(req("dialogue")).await.unwrap(), "main-model");

        // 2. 认知/后台任务共享标准路由（无需为每个角色强制拆分全套路由），但运行态仍按角色归属隔离
        for agent in [&claude, &deepseek, &vivian, &nana] {
            assert_eq!(
                agent.generate(req("inner_monologue")).await.unwrap(),
                "shared-cognition-tier"
            );
            assert_eq!(
                agent.generate(req("diary")).await.unwrap(),
                "shared-cognition-tier"
            );
        }

        // 3. 诊断信息准确反映各角色实际解析结果
        let info = claude.resolved_route_info("dialogue", "");
        assert_eq!(info["primary"]["route"], "companion_claude");
        assert_eq!(info["primary"]["model"], "claude-sonnet");
        let cog_info = claude.resolved_route_info("inner_monologue", "");
        assert_eq!(cog_info["primary"]["route"], "cognition");
        assert_eq!(cog_info["primary"]["model"], "shared-cognition-tier");
    }

    #[tokio::test]
    async fn provider_preset_transport_reload_preserves_live_tcp_while_switching_to_websocket() {
        use crate::plugins::{upsert_provider_preset,ProviderPresetData};
        use futures::{SinkExt,StreamExt};
        use tokio::io::{AsyncReadExt,AsyncWriteExt};
        use serde_json::json;
        let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint=format!("http://{}",listener.local_addr().unwrap());
        let id=format!("transport_{}",uuid::Uuid::new_v4().simple());
        let mut spec=json!({"id":id,"providerType":"duplex","endpoint":endpoint,
            "adapters":[{"providerType":"duplex","endpoint":endpoint,"source":"https://fixture.example/docs",
                "native":{"codec":"program","auth":"program","path":"/wire","program":{
                    "transport":"tcp","encode":{},"headers":{"x-test":{"$get":"/key"}},"evidence":["x-test"],
                    "send":{"$base64":{"$get":"/headers/x-test"}},"framing":"lines",
                    "rules":[{"emit":[{"type":"Text","content":{"$get":"/frame"}},{"type":"Done","finish_reason":"stop"}]}],
                    "fixtures":[{"input":{},"body":{},"headers":{"x-test":"test"},"sent":"dGVzdAo=","received":"Im9rIgo=",
                    "frames":["ok"],"events":[{"type":"Text","content":"ok"},{"type":"Done","finish_reason":"stop"}]}]
                }}}]});
        let install=|v:&serde_json::Value|upsert_provider_preset(serde_json::from_value::<ProviderPresetData>(v.clone()).unwrap()).unwrap();
        install(&spec);
        let mut config=AppConfig::default();
        config.network.proxy_mode="direct".into();
        config.ai.endpoint=Some(endpoint);
        config.ai.provider="duplex".into();
        config.ai.api_key=Some("test".into());
        config.ai.model="sample".into();
        let root=ModelRouter::new(&config).unwrap();
        let character=root.for_character("vivian");
        let live=character.active_view();
        let old=async {live.main_provider().unwrap().call_chat(vec![]).await.unwrap()};
        let switch=async {
            let(mut socket,_)=listener.accept().await.unwrap();
            let mut bytes=[0;5];
            socket.read_exact(&mut bytes).await.unwrap();
            assert_eq!(&bytes,b"test\n");
            // A missing catalog entry cannot replace the active program on
            // disk, even while an earlier request owns a live socket.
            let current=||crate::plugins::builtin_provider_presets().unwrap().into_iter().find(|row|row.id==id).unwrap();
            let expected=serde_json::to_value(current()).unwrap();
            let mut bad=expected.clone();
            bad["adapters"][0]["native"]["program"]["network"]=json!({"driver":{"streamProvider":uuid::Uuid::new_v4().to_string()}});
            let rejected=crate::plugins::upsert_provider_preset_if_unchanged(serde_json::from_value(bad).unwrap(),&expected);
            assert!(rejected.is_err());
            assert_eq!(serde_json::to_value(current()).unwrap(),expected);
            let p=&mut spec["adapters"][0]["native"]["program"];
            p["transport"]=json!("websocket");
            for key in ["send","framing"]{p.as_object_mut().unwrap().remove(key);}
            for key in ["sent","received"]{p["fixtures"][0].as_object_mut().unwrap().remove(key);}
            install(&spec);
            root.hot_reload_from(&config).unwrap();
            let server=async {
                let(stream,_)=listener.accept().await.unwrap();
                let mut ws=tokio_tungstenite::accept_async(stream).await.unwrap();
                ws.next().await.unwrap().unwrap();
                ws.send(tokio_tungstenite::tungstenite::Message::Text("\"new\"".into())).await.unwrap();
            };
            let next=character.active_view();
            let ((),answer)=tokio::join!(server,async{next.main_provider().unwrap().call_chat(vec![]).await.unwrap()});
            socket.write_all(b"\"old\"\n").await.unwrap();
            answer
        };
        let answers=tokio::time::timeout(std::time::Duration::from_secs(15),async{tokio::join!(old,switch)}).await;
        crate::plugins::remove_provider_preset("llm",&id).unwrap();
        assert_eq!(answers.unwrap(),("old".to_owned(),"new".to_owned()));
    }

    #[tokio::test]
    async fn provider_preset_native_reload_changes_existing_character_and_keeps_inflight_view() {
        use crate::plugins::{upsert_provider_preset, upsert_provider_preset_if_unchanged, ProviderPresetData};
        use axum::{routing::post, Json, Router};
        use serde_json::json;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new()
            .route("/before", post(|| async { Json(json!({"content":[{"type":"text","text":"old"}]})) }))
            .route("/after", post(|Json(body): Json<serde_json::Value>| async move {
                let text = if body["replacement"] == 123 { "new" } else { "wrong parameter" };
                Json(json!({"answer":[{"type":"message","content":[{"type":"output_text","text":text}]}]}))
            }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let id = format!("native_fixture_{}", uuid::Uuid::new_v4().simple());
        let row: ProviderPresetData = serde_json::from_value(json!({
            "id":id,"providerType":"fixture","endpoint":endpoint,
            "adapters":[{"providerType":"fixture","endpoint":endpoint,"source":"https://fixture.example/docs",
                "native":{"codec":"anthropic","auth":"api_key","path":"/before","revision":"2023-06-01"}}]
        })).unwrap();
        let (row,_,_) = upsert_provider_preset(row).unwrap();
        let expected = serde_json::to_value(&row).unwrap();
        let mut config = AppConfig::default();
        config.network.proxy_mode = "direct".into();
        config.ai.endpoint = Some(endpoint);
        config.ai.provider = "fixture".into();
        config.ai.api_key = Some("fixture".into());
        config.ai.model = "example".into();
        config.ai.max_tokens = 123;
        config.ai.send_max_tokens = true;
        let router = ModelRouter::new(&config).unwrap();
        let character = router.for_character("vivian");
        let held = character.active_view();
        let mut updated = row;
        updated.adapters[0].native = Some(serde_json::from_value(json!({
            "codec":"responses","auth":"bearer","path":"/after",
            "response":[{"field":"output","wire":"answer"}]
        })).unwrap());
        updated.adapters[0].sampling = Some(serde_json::from_value(json!({
            "temperaturePath":null,"maxTokensPath":"/replacement"
        })).unwrap());
        let mut broken = updated.clone();
        broken.adapters[0].native.as_mut().unwrap().path = "//other.example".into();
        assert!(upsert_provider_preset_if_unchanged(broken, &expected).is_err());
        upsert_provider_preset_if_unchanged(updated.clone(), &expected).unwrap();
        router.hot_reload_from(&config).unwrap();
        let messages = vec![crate::types::response::ChatMessage::user("test")];
        let old = held.main_provider().unwrap().call_chat(messages.clone()).await.unwrap();
        let latest = character.active_view();
        let new = latest.main_provider().unwrap().call_chat(messages.clone()).await.unwrap();
        updated.adapters[0].native = Some(serde_json::from_value(json!({
            "codec":"program","auth":"program","path":"/before",
            "program":{
                "encode":{"prompt":{"$get":"/input/messages"}},
                "headers":{"x-key":{"$get":"/key"}},
                "rules":[{"emit":[{"type":"Text","content":{"$concat":["vm:",{"$get":"/frame/content/0/text"}]}},{"type":"Done","finish_reason":"stop"}]}],
                "evidence":["content","x-key"],
                "fixtures":[{"input":{"messages":[]},"body":{"prompt":[]},"headers":{"x-key":"test"},
                    "frames":[{"content":[{"text":"yes"}]}],"events":[{"type":"Text","content":"vm:yes"},{"type":"Done","finish_reason":"stop"}]}]
            }
        })).unwrap());
        upsert_provider_preset(updated).unwrap();
        router.hot_reload_from(&config).unwrap();
        let vm = character.active_view().main_provider().unwrap().call_chat(messages).await.unwrap();
        assert_eq!(vm,"vm:old");
        crate::plugins::remove_provider_preset("llm", &id).unwrap();
        server.abort();
        assert_eq!((old.as_str(),new.as_str()), ("old","new"));
    }

    #[test]
    fn hot_reload_from_propagates_atomically_to_all_cloned_character_routers() {
        let mut initial = AppConfig::default();
        initial.enable_routing_matrix = true;
        initial.ai.provider = "openai".into();
        initial.ai.model = "gpt-main-v1".into();
        initial.ai.api_key = Some("sk-test-main".into());
        initial.ai.endpoint = Some("https://api.example.com/v1".into());
        initial.network.proxy_mode = "direct".into();

        let root = ModelRouter::new(&initial).unwrap();
        let vivian = root.for_character("vivian");
        let nana = root.for_character("nana");
        assert_eq!(vivian.dialogue_model_name("dialogue"), "gpt-main-v1");
        assert_eq!(nana.dialogue_model_name("inner_monologue"), "gpt-main-v1");
        assert!(!vivian.uses_proxy());

        let mut updated = initial.clone();
        updated.network.proxy_mode = "manual".into();
        updated.routing_matrix.insert(
            "companion_vivian".into(),
            TaskRouteConfig {
                provider_type: "openai".into(),
                model: "vivian-v2".into(),
                api_key: "sk-vivian-v2".into(),
                endpoint: "https://vivian.example.com/v1".into(),
                ..TaskRouteConfig::empty()
            },
        );
        updated.routing_tiers.insert(
            "cognition".into(),
            TaskRouteConfig {
                provider_type: "openai".into(),
                model: "cognition-v2".into(),
                api_key: "sk-cog-v2".into(),
                endpoint: "https://cog.example.com/v1".into(),
                ..TaskRouteConfig::empty()
            },
        );

        root.hot_reload_from(&updated).unwrap();

        // 既有的角色大脑句柄立刻读到热重载后的新模型与代理状态，不再停留在旧快照
        assert_eq!(vivian.dialogue_model_name("dialogue"), "vivian-v2");
        assert_eq!(vivian.dialogue_model_name("inner_monologue"), "cognition-v2");
        assert_eq!(nana.dialogue_model_name("inner_monologue"), "cognition-v2");
        assert_eq!(nana.dialogue_model_name("dialogue"), "gpt-main-v1");
        assert!(vivian.uses_proxy());
        assert!(nana.uses_proxy());
    }

    #[tokio::test]
    async fn two_level_concurrency_prevents_one_character_from_starving_another() {
        let root = ModelRouter::new(&AppConfig::default()).unwrap();
        let vivian = root.for_character("vivian");
        let nana = root.for_character("nana");

        // Vivian 占满单角色 auxiliary 配额（PER_CHARACTER_LANE_CAP = 2）
        let _v1 = vivian
            .acquire_route_permit_for("inner_monologue", "vivian")
            .await
            .unwrap();
        let _v2 = vivian
            .acquire_route_permit_for("diary", "vivian")
            .await
            .unwrap();

        // Vivian 自己的第 3 个 auxiliary 请求会被单角色配额挡住，无法抢光全局 4 个额度
        let vivian_third = tokio::time::timeout(
            Duration::from_millis(60),
            vivian.acquire_route_permit_for("inner_monologue", "vivian"),
        )
        .await;
        assert!(vivian_third.is_err(), "single character should cap at PER_CHARACTER_LANE_CAP");

        // Nana 立即拿到自己的 2 个 auxiliary 配额，完全不被 Vivian 饿死
        let _n1 = tokio::time::timeout(
            Duration::from_millis(100),
            nana.acquire_route_permit_for("inner_monologue", "nana"),
        )
        .await
        .expect("nana slot 1 must not be starved by vivian")
        .unwrap();
        let _n2 = tokio::time::timeout(
            Duration::from_millis(100),
            nana.acquire_route_permit_for("diary", "nana"),
        )
        .await
        .expect("nana slot 2 must not be starved by vivian")
        .unwrap();

        // work_agent 信号量已实际注册并生效（上限 2）
        assert!(root.get_semaphore(TASK_WORK_AGENT).is_some());
        let _w1 = root
            .acquire_route_permit_for(TASK_WORK_AGENT, "")
            .await
            .unwrap();
        let _w2 = root
            .acquire_route_permit_for(TASK_WORK_AGENT, "")
            .await
            .unwrap();
        let w3 = tokio::time::timeout(
            Duration::from_millis(60),
            root.acquire_route_permit_for(TASK_WORK_AGENT, ""),
        )
        .await;
        assert!(w3.is_err(), "work_agent semaphore must enforce cap=2");
    }

    #[test]
    fn temperature_search_and_emit_controls_are_isolated_per_character() {
        let root = ModelRouter::new(&AppConfig::default()).unwrap();
        let vivian = root.for_character("vivian");
        let nana = root.for_character("nana");

        vivian.set_temperature_override(Some(0.95));
        vivian.set_enable_search(true);

        let v_opts = vivian.call_options(&req("dialogue").with_character_id("vivian"));
        let n_opts = nana.call_options(&req("dialogue").with_character_id("nana"));
        assert_eq!(v_opts.temperature, Some(0.95));
        assert_eq!(v_opts.enable_search, Some(true));
        assert_eq!(n_opts.temperature, None);
        assert_eq!(n_opts.enable_search, Some(false));
        assert!(vivian.is_enable_search());
        assert!(!nana.is_enable_search());

        // 按角色引用计数转发回退事件
        root.set_emit_enabled_for("vivian", true);
        root.set_emit_enabled_for("vivian", true);
        assert!(vivian.is_emit_enabled_for("vivian"));
        assert!(!nana.is_emit_enabled_for("nana"));
        root.set_emit_enabled_for("vivian", false);
        assert!(vivian.is_emit_enabled_for("vivian"));
        root.set_emit_enabled_for("vivian", false);
        assert!(!vivian.is_emit_enabled_for("vivian"));
    }

    #[test]
    fn circuit_breaker_identities_are_isolated_by_endpoint_and_key_for_same_model() {
        let base_a = crate::providers::base::ProviderBase::new(
            "sk-vivian-key".into(),
            "https://vivian.api.example.com/v1".into(),
            "gpt-4o".into(),
            0.7,
            2048,
        );
        let base_b = crate::providers::base::ProviderBase::new(
            "sk-nana-key".into(),
            "https://nana.api.example.com/v1".into(),
            "gpt-4o".into(),
            0.7,
            2048,
        );
        let name_a = base_a.circuit_breaker.read().name.clone();
        let name_b = base_b.circuit_breaker.read().name.clone();
        assert!(!Arc::ptr_eq(&base_a.circuit_breaker, &base_b.circuit_breaker));
        assert_ne!(name_a, name_b, "distinct endpoints/keys must not share a circuit breaker");
        assert!(!name_a.contains("sk-vivian-key"), "api key must never appear in breaker name");
    }
}
