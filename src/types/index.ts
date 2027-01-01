// TypeScript 类型定义 - 与 Rust 后端结构对齐

/** AI 响应 - 对应 backend `AiResponse` */
export interface AiResponse {
  text: string;
  sticker?: StickerRef | null;
  motion: string;
  expression: string;
  emotion_score: number;
  execution_result?: string | null;
  source?: string;
  importance_user?: number;
  importance_ai?: number;
}

/** 链接卡片 - 类似微信分享链接预览 */
export interface LinkCard {
  url: string;
  title: string;
  description?: string;
  source?: string;
}

/** 聊天消息 - 对应 backend `ChatMessage` */
export interface ChatMessage {
  role: 'user' | 'assistant' | 'system';
  content: string;
  timestamp?: string;
  /** 链接卡片（AI分享网页时渲染） */
  linkCard?: LinkCard;
  /** 元数据（对应后端metadata） */
  metadata?: Record<string, any>;
}

/** 记忆类型 - 对应 backend `MemoryType` (snake_case) */
export type MemoryType =
  | 'short_term'
  | 'mid_term'
  | 'long_term'
  | 'user'
  | 'feedback'
  | 'project'
  | 'reference'
  | 'general'
  | 'preference'
  | 'identity'
  | 'important_event'
  | 'knowledge'
  | 'temporary_context'
  | 'casual_conversation'
  | 'observation_note'
  | 'session_summary'
  | 'insight'
  | 'inner_monologue'
  | 'event'
  | 'skill'
  | 'emotional'
  | 'contextual'
  | 'seed';

/** 记忆条目 - 对应 backend `MemoryItem` */
export interface MemoryItem {
  id: string;
  content: string;
  memory_type: MemoryType;
  importance: number;
  tags: string[];
  created_at: string;
  last_accessed: string;
  access_count: number;
  embedding?: number[] | null;
  expiration?: string | null;
  source: string;
  metadata?: Record<string, unknown> | null;
  /** 后端部分场景返回的统一时间戳（Unix 秒/毫秒或 ISO 字符串），缺失时回退到 created_at */
  timestamp?: number | string;
  /** 后端会话封包 ID（seal 时回填），与 metadata.session_id 互补 */
  episode_id?: string | null;
}

// 四层记忆的数据类型

/** 统一事件账本 - 事件可见性分级 */
export type EventVisibility =
  | { Public: [] }
  | { Participants: [] }
  | { Private: [string] }; // owner_id

/** 统一事件账本条目 */
export interface UnifiedEvent {
  id: string;
  timestamp: number;
  sender: string;
  receiver: string;
  event_type: string; // "dialogue" | "observer_note" | ...
  content_preview: string;
  context_tags: string[];
  visibility: EventVisibility;
}

/** 共享世界知识分类 */
export type WorldFactCategory =
  | 'UserPreference'
  | 'HouseRule'
  | 'Environment'
  | 'SharedEvent';

/** 共享世界知识条目 */
export interface WorldFact {
  id: string;
  fact_text: string;
  category: WorldFactCategory;
  importance: number;
  contributors: string[];
  source_event_ids: string[];
  created_at: number;
  last_reinforced_at: number;
  reinforcement_count: number;
}

/** 关系认知事实分类 */
export type RelationshipFactCategory =
  | 'Personality'
  | 'Preference'
  | 'Habit'
  | 'Incident';

/** 关系认知事实（A 对 B 的认知） */
export interface RelationshipFact {
  id: string;
  owner_agent: string;
  target_agent: string;
  fact_text: string;
  category: RelationshipFactCategory;
  confidence: number;
  source_event_ids: string[];
  created_at: number;
  last_reinforced_at: number;
  reinforcement_count: number;
}

/** 记忆管理面板数据层 */
export type MemoryDataSource =
  | 'memory' // 角色私有记忆（已有）
  | 'events' // 统一事件账本
  | 'world' // 共享世界知识
  | 'facts'; // 关系认知事实

// Mind Inspector - 心智观察器数据结构

/** 神经内分泌与双过程睡眠遥测快照 - 对应后端 psychology::endocrine::EndocrineSnapshot */
export interface EndocrineSnapshot {
  dopamine: number;
  serotonin: number;
  norepinephrine: number;
  cortisol: number;
  oxytocin: number;
  melatonin: number;
  adenosine: number;
  is_resting: boolean;
  chronotype_shift_hours: number;
  sleep_pressure: number;
  alertness: number;
  pad: { pleasure: number; arousal: number; dominance: number };
  drives: {
    seeking: number;
    care: number;
    play: number;
    rest_pressure: number;
    withdrawal: number;
    affiliation: number;
  };
  modulation: {
    arousal_gain: number;
    selection_threshold: number;
    deliberation_depth: number;
    social_openness: number;
  };
}

/** 角色自我日程条目 - 对应后端 mind::agenda::AgendaBlock */
export interface AgendaBlockView {
  id: string;
  kind: 'quiet_coexist' | 'rest' | 'explore' | 'reflect' | 'follow_up_later';
  title: string;
  rationale: string;
  topic?: string | null;
  created_at: number;
  earliest_at: number;
  expires_at: number;
  duration_mins: number;
  status: 'planned' | 'active' | 'completed' | 'deferred' | 'abandoned';
}

/** 角色统一大脑执行中枢快照 - 对应后端 mind::executive::ExecutiveSnapshot */
export type PetFocus = 'idle' | 'away' | 'rest' | 'busy' | 'listening' | 'reading' | 'reflecting'
  | 'considering' | 'returning' | 'curious' | 'uncertain' | 'settled' | 'tired';

export interface FocusCue {
  character_id: string;
  focus: PetFocus;
  revision: number;
  since: number;
}

export interface PrivateActivity {
  id: number;
  kind: 'private_explore' | 'reflect_and_journal';
  stage: 'planned' | 'running' | 'reviewing' | 'paused' | 'completed' | 'failed' | 'abandoned';
  block: string | null;
  resumed_at: number | null;
  topic: string;
  started: number;
  expires: number;
  next_at: number;
  attempts: number;
  interruption: string | null;
}

export interface BrainExecutiveSnapshot {
  active_intention: {
    kind:
      | 'quiet_presence'
      | 'rest_and_recover'
      | 'private_explore'
      | 'reflect_and_journal'
      | 'engage_user'
      | 'engage_peer';
    rationale: string;
    topic?: string | null;
    committed_at: number;
    expires_at: number;
    agenda_block_id?: string | null;
    origin: string;
  };
  last_trigger?: unknown;
  open_agenda: AgendaBlockView[];
  recent_intentions: Array<{
    kind: string;
    rationale: string;
    committed_at: number;
  }>;
  conscious?: Omit<FocusCue, 'character_id'> & {
    intention: string; subject: string | null; interruption: string | null;
    feeling: string | null; cause: string | null; user_present: boolean;
  };
  continuity?: {
    work: PrivateActivity | null;
    last_return: number;
    interaction: { cause: string; at: number; strength: number } | null;
    history: Array<{ activity: PrivateActivity; at: number; outcome: string; source: string | null; resolved: boolean }>;
  };
}

/** 单条模型路由候选信息 */
export interface ResolvedRouteCandidate {
  route: string;
  source: string;
  model: string;
}

/** 单角色单任务的实时解析模型路由 */
export interface ResolvedRouteInfo {
  task_type: string;
  character_id: string;
  primary: ResolvedRouteCandidate | null;
  fallback_chain: ResolvedRouteCandidate[];
}

/** 单角色大脑各核心链路的独立模型路由快照 */
export interface CharacterModelRoutingSnapshot {
  dialogue: ResolvedRouteInfo;
  inner_monologue: ResolvedRouteInfo;
  diary: ResolvedRouteInfo;
  reflection: ResolvedRouteInfo;
  memory: ResolvedRouteInfo;
}

/** 实时心智快照 - 对应后端 get_mind_state */
export interface MindState {
  character_id: string;
  character_name: string;
  attention_top: Array<{ entity: string; weight: number }>;
  goals: Array<{ id: string; description: string; priority: number; active: boolean }>;
  current_thought: string;
  inner_monologue_enabled?: boolean;
  endocrine?: EndocrineSnapshot;
  executive?: BrainExecutiveSnapshot;
  model_routing?: CharacterModelRoutingSnapshot;
}

/** 信念类别 - 对应后端 BeliefCategory */
export type BeliefCategory =
  | 'Trait'
  | 'Habit'
  | 'Preference'
  | 'State'
  | 'Relationship';

/** 信念状态 - 对应后端 BeliefStatus */
export type BeliefStatus = 'Stable' | 'Questioning' | 'Superseded';

/** 信念条目 - 对应后端 Belief */
export interface BeliefView {
  id: string;
  statement: string;
  subject: string;
  category: BeliefCategory;
  confidence: number;
  source_memory_ids: string[];
  source_episode_ids: string[];
  created_at: number;
  last_reinforced_at: number;
  reinforcement_count: number;
  contradiction_count?: number;
  status?: BeliefStatus;
  metric?: string | null;
  value?: number | null;
  match_labels?: string[];
  superseded_by?: string | null;
}

/**
 * 心情状态 - 对应 backend `get_current_mood` 返回值。
 *
 * 前 8 项来自 `psychology::mood::MoodSnapshot`（Emotion/Needs/Relationship 的实时投影，
 * 不落盘、不参与决策）；其余为命令层补齐的展示字段。两者共同构成该命令的完整契约。
 */
export interface MoodState {
  /** 效价 -1.0 ~ 1.0 */
  valence: number;
  /** 唤醒度 0.0 ~ 1.0 */
  arousal: number;
  /** 掌控感/自主度 0.0 ~ 1.0（PAD 第三轴） */
  dominance?: number;
  /** Borbély 双过程综合睡眠压 0.0 ~ 1.0 */
  sleep_pressure?: number;
  /** 主导情绪标签（7 项 EmotionLabel 之一） */
  primary_emotion: string;
  /** 次要情绪标签 */
  secondary_emotion: string;
  /** 主导情绪强度 0.0 ~ 1.0 */
  primary_intensity: number;
  /** 疲劳度 0-100（由空闲时长 + 需求未满足度推导） */
  fatigue: number;
  /** 当前压力 0-100（由负面情绪 + 安全需求推导） */
  stress: number;
  /** 关系综合分 0-100 */
  relationship_score: number;
  /** 精力 0-100 = 100 - fatigue */
  energy: number;
  /** 专注力 0-100 = arousal × 100 */
  focus: number;
  intimacy: number;
  trust: number;
  positive_affect: number;
  negative_affect: number;
  /** 主导情绪中文名 */
  mood_label: string;
  /** 效价映射到 0-100 的心情分 */
  mood_score: number;
  /** 同 `primary_emotion` */
  mood_emotion: string;
  /** 同 `secondary_emotion` */
  mood_secondary: string;
  /** 同 `mood_label` */
  emotion_label: string;
  /** 同 `primary_emotion` */
  emotion_key: string;
}

/** 工具信息 - 对应 backend tool schema */
export interface ToolInfo {
  name: string;
  description: string;
  category: string;
  /** 后端字段名为 input_schema（此处为历史别名，部分调用方仍用它） */
  parameters_schema?: Record<string, unknown>;
  input_schema?: Record<string, unknown>;
  is_read_only?: boolean;
  /** 是否明确允许按调用上下文复用结果；只读工具不一定可缓存。 */
  is_cacheable?: boolean;
  risk?: 'safe' | 'fs-read' | 'fs-write' | 'shell' | 'network' | 'input-control';
  /** 是否为智能体自进化创建的自建工具 */
  is_custom?: boolean;
  /** 工具归属侧别（后端由单一真相源推导） */
  scope?: 'companion' | 'work' | 'both';
  /** 陪伴侧是否启用（未被用户禁用） */
  companion_enabled?: boolean;
  /** 工作侧是否启用（未被用户禁用） */
  work_enabled?: boolean;
  /** 陪伴侧是否锁定（锁定 = 不可禁用） */
  companion_locked?: boolean;
  /** 工作侧是否锁定（锁定 = 不可禁用） */
  work_locked?: boolean;
}

/** 系统信息 - 对应 backend `get_system_info` 返回 */
export interface SystemInfo {
  cpu_usage: number;
  memory_usage: number;
  cpu_count: number;
  total_memory: number;
  used_memory?: number;
  available_memory?: number;
  uptime?: number;
  host_name?: string;
  os_name?: string;
  os_version?: string;
}

/** 模型信息 - 对应 backend `get_model_info` 返回 */
export interface ModelInfo {
  model_name: string;
  version: string;
  expressions: string[];
  motions: string[];
  model_kind?: string;
  display_scale?: number;
}

/** 流式聊天事件载荷 */
export interface ChatChunkPayload {
  text: string;
}

export interface ChatDonePayload {
  text: string;
  motion: string;
  expression: string;
  emotion_score: number;
}

export interface ChatErrorPayload {
  error: string;
}

/** 应用配置根结构（部分关键字段） */
export interface AppConfig {
  base: {
    model_path: string;
    language: string;
  };
  window: {
    width: number;
    height: number;
    title: string;
    max_size: [number, number];
  };
  ai: {
    provider: string;
    model: string;
    temperature: number;
    max_tokens: number;
  };
  [key: string]: unknown;
}

/** TTS 引擎 - 对应 backend `TtsEngine` */
export type TtsEngine =
  | 'none'
  | 'edgetts'
  | 'azure'
  | 'gptsovits'
  | 'fishspeech'
  | 'bertvits2'
  | 'minimax'
  | 'doubao'
  | 'mimo'
  | 'elevenlabs';

/** TTS 配置 - 对应 backend `TtsConfig` */
export interface TtsConfig {
  enabled: boolean;
  rate: number;
  volume: number;
  voice_id?: string | null;
  engine: TtsEngine;
  fallback_engine?: TtsEngine | null;
  retry_count?: number;
  // Azure
  azure_key?: string | null;
  azure_region?: string | null;
  azure_style?: string | null;
  azure_style_degree?: number | null;
  azure_role?: string | null;
  azure_pitch?: number | null;
  azure_output_format?: string | null;
  // GPT-SoVITS
  gpt_sovits_url?: string | null;
  gpt_sovits_install_path?: string | null;
  gpt_sovits_config_path?: string | null;
  gpt_sovits_gpt_model?: string | null;
  gpt_sovits_sovits_model?: string | null;
  gpt_sovits_gpu?: number | null;
  gpt_sovits_port?: number | null;
  gpt_sovits_python_path?: string | null;
  gpt_sovits_ref_audio?: string | null;
  gpt_sovits_prompt_text?: string | null;
  gpt_sovits_prompt_lang?: string | null;
  gpt_sovits_aux_ref_audios?: string[] | null;
  gpt_sovits_parallel_infer?: boolean | null;
  gpt_sovits_text_split_method?: string | null;
  gpt_sovits_top_k?: number | null;
  gpt_sovits_top_p?: number | null;
  gpt_sovits_temperature?: number | null;
  gpt_sovits_auto_start?: boolean;
  gpt_sovits_dual_instance?: boolean;
  gpt_sovits_second_port?: number | null;
  // Fish Speech
  fish_speech_url?: string | null;
  fish_speech_key?: string | null;
  fish_speech_character?: string | null;
  fish_speech_format?: string | null;
  fish_speech_ref_audio?: string | null;
  fish_speech_ref_text?: string | null;
  // Fish Speech 本地服务管理（一键启动）
  fish_speech_install_path?: string | null;
  fish_speech_python_path?: string | null;
  fish_speech_port?: number | null;
  fish_speech_auto_start?: boolean;
  fish_speech_llama_checkpoint_path?: string | null;
  fish_speech_decoder_checkpoint_path?: string | null;
  fish_speech_half?: boolean;
  fish_speech_compile?: boolean;
  // MiniMax
  minimax_key?: string | null;
  minimax_voice_id?: string | null;
  minimax_model?: string | null;
  minimax_format?: string | null;
  minimax_sample_rate?: number | null;
  // 豆包(火山引擎)
  doubao_appid?: string | null;
  doubao_access_token?: string | null;
  doubao_cluster?: string | null;
  doubao_voice_type?: string | null;
  doubao_format?: string | null;
  doubao_sample_rate?: number | null;
  // 小米 MiMo（语音克隆）
  mimo_key?: string | null;
  mimo_voice_audio_path?: string | null;
  mimo_model?: string | null;
  mimo_endpoint?: string | null;
  mimo_style_prompt?: string | null;
  // ElevenLabs（云端音色库/克隆）
  elevenlabs_key?: string | null;
  elevenlabs_voice_id?: string | null;
  elevenlabs_model?: string | null;
  elevenlabs_output_format?: string | null;
  elevenlabs_endpoint?: string | null;
  elevenlabs_stability?: number | null;
  elevenlabs_similarity_boost?: number | null;
  elevenlabs_style?: number | null;
  elevenlabs_speaker_boost?: boolean | null;
}

/** GPT-SoVITS 服务运行状态 - 对应 backend `ServiceState` */
export type GptSoVitsServiceStatus =
  | 'stopped'
  | 'starting'
  | 'running'
  | 'stopping'
  | 'crashed';

export interface GptSoVitsServiceState {
  status: GptSoVitsServiceStatus;
  pid?: number | null;
  error?: string | null;
  command_line?: string | null;
  endpoint?: string | null;
  instances?: Array<{
    port: number;
    status: GptSoVitsServiceStatus;
    pid?: number | null;
    endpoint: string;
    error?: string | null;
  }>;
  dual_instance?: boolean;
}

/** Whisper 本地 ASR 服务状态 - 对应 backend `WhisperServiceState` */
export type WhisperServiceStatus =
  | 'stopped'
  | 'installing'
  | 'starting'
  | 'running'
  | 'stopping'
  | 'crashed';

export interface WhisperServiceState {
  status: WhisperServiceStatus;
  pid?: number | null;
  error?: string | null;
  command_line?: string | null;
  endpoint?: string | null;
  port?: number | null;
}

/** Fish Speech 本地 TTS 服务状态 */
export type FishSpeechServiceStatus =
  | 'stopped'
  | 'starting'
  | 'running'
  | 'stopping'
  | 'crashed';

export interface FishSpeechServiceState {
  status: FishSpeechServiceStatus;
  pid?: number | null;
  error?: string | null;
  command_line?: string | null;
  endpoint?: string | null;
  port?: number | null;
}

export type OllamaServiceStatus =
  | 'stopped'
  | 'starting'
  | 'running'
  | 'stopping'
  | 'crashed';

/** Ollama 本地嵌入服务状态 - 对应 backend `OllamaServiceState` */
export interface OllamaServiceState {
  status: OllamaServiceStatus;
  pid?: number | null;
  error?: string | null;
  endpoint?: string | null;
}

/** 关系信息 - 对应 backend `get_relationship` 返回 */
export interface RelationshipInfo {
  stage: string;
  intimacy: number;
  trust: number;
  respect: number;
  dependency: number;
  familiarity: number;
  interaction_count: number;
  consecutive_positive: number;
  consecutive_negative: number;
  permanent_stage: string;
  temporary_stage?: string | null;
  effective_stage_label: string;
  last_interaction_time: number;
  milestones: Array<{
    description: string;
    intimacy: number;
    timestamp: string;
  }>;
}

/** 主动对话 tick 上下文 - 传给 `proactive_tick` */
export interface ProactiveTickContext {
  idle_seconds: number;
  away_seconds: number;
  user_present: boolean;
  interaction_count_today: number;
  active_window: string;
  window_changed: boolean;
  last_topic_relevant: boolean;
  has_relevant_memory: boolean;
  drag_distance: number;
  user_emotion: string;
}

/** 主动对话消息 */
export interface ProactiveMessage {
  /** 仅气泡随发言使用，后台会按动作词表校验。 */
  expression?: string;
  /** 消息文本内容（对应后端 PendingMessage.content） */
  content: string;
  trigger: string;
  timestamp: number;
  priority: number;
  listener?: string | null;
  /** 投递渠道：bubble=桌宠气泡，chat_window=微信风格聊天窗口 */
  delivery_channel?: 'bubble' | 'chat_window';
}

/** 主动对话 tick 响应 */
export interface ProactiveTickResponse {
  produced: boolean;
  messages: ProactiveMessage[];
  /** LLM 推荐的下次 tick 间隔（毫秒），后端 adaptive_tick 启用时根据空闲时间动态调整 */
  recommended_next_interval_ms?: number;
  /** 跨角色冷却时长（毫秒），后端按角色 reluctance 差异化下发 */
  effective_cross_cooldown_ms?: number;
}

/** 环境信息 */
export interface EnvironmentInfo {
  active_window: string;
  mouse_position: [number, number];
  system_time: string;
  battery?: {
    is_charging: boolean;
    percent: number;
  } | null;
}

/** 用户活动状态 */
export interface UserActivity {
  idle_seconds: number;
  away_seconds: number;
  user_present: boolean;
  last_input_time: number;
}

/** 启动问候响应 */
export interface StartupGreeting {
  greeting: string;
  /** LLM 调用失败时的错误信息（greeting 为空时可能携带） */
  error?: string | null;
}

export interface StickerRef {id:string;character_id:string;category?:string;version:string;label:string;meaning:string}
