//! Memory 模块：统一记忆管理系统。
//!
//! 包含：记忆管理器、类型定义、过滤器、过期合并、时间戳记忆、自动提取器、
//! 嵌入服务、向量检索、写入时 LLM 增强、混合检索、陈旧度提示、分词器。

pub mod age;
pub mod agentic_recall;
pub mod auto_extractor;
pub(crate) mod fact_time;
pub mod extraction_queue;
pub mod retrieval_budget;
pub mod summary_commit;
pub mod conflict;
pub mod consolidation;
pub mod conversation_archive;
pub mod companion_policy;
pub mod conversations;
pub mod conversation_semantics;
pub mod kinds;
pub mod embedding;
pub mod embedding_registry;
pub mod entity_extract;
pub mod entry_store;
pub use entry_store::relation_state;
pub mod episode;
pub mod evidence;
pub mod filter;
pub mod graph_store;
pub mod git_history;
pub mod hooks;
pub mod lifecycle;
pub mod manager;
pub mod memory_md;
pub mod note_review;
pub mod observer;
pub mod memory_router;
pub mod ollama_service;
pub mod ongoing_tasks;
pub mod pipeline;
pub mod provenance;
pub mod qdrant;
pub mod query_embedding;
pub mod recall_policy;
pub mod redact;
pub mod relationship_narrative;
pub mod recycle_bin;
pub mod refiner;
pub mod relaxation;
pub mod relational_recall;
pub mod retention;
pub mod retriever;
pub mod session_compressor;
pub mod session_summary;
pub mod search_index;
pub mod seed;
pub mod step_health;
pub mod strategy;
pub mod takes_fence;
pub mod unified_event_ledger;
pub mod event_time;
pub mod time_stamped;
pub mod tokenize;
pub mod topic_merger;
pub mod topic_manager;
pub mod topic_organizer;
pub mod world_knowledge;
pub mod types;
pub mod user_facts;
pub mod user_model;
pub mod verifier;
pub mod vector_search;

pub use age::{bump_visit, compute_heat_score, init_heat};
pub use embedding::{build_embedding, default_embedding, HashingMemoryEmbedding, MemoryEmbeddingProvider};
pub use embedding_registry::{
    all_models, lookup as lookup_embedding_model, normalize_dimension, resolve_dimension,
    EmbeddingModelSpec, EmbeddingSource,
};
pub use evidence::{derive_status, effective_disputation, effective_reinforcement, evidence_score, maybe_mark_sub_zero, EvidenceStatus};
pub use hooks::{HookJudge, HookJudgeLlmClient};
pub use lifecycle::health_score;
pub use manager::MemoryManager;
pub use memory_router::{route_sync, MemoryDestination, RouteContext};
pub use pipeline::{ConsolidationPipeline, ConsolidationReport};
pub use relaxation::{RelaxationLadder, STAGE_NAMES as RELAXATION_STAGE_NAMES};
pub use retention::{MemoryExpirationRule, MemoryRetentionPolicy, MemoryRetentionGuard, QuadraticDecay};
pub use refiner::{keyword_prefilter, llm_refine, refine_candidates};
pub use recycle_bin::{RecycleBin, RecycleBinData, RecycleEntry};
pub use retriever::{attach_items_with_weights, MemoryRetrievalFilter, RetrievalHit, RetrievalResultType, RetrievalWeights};
pub use strategy::{
    create_strategy, AutoStrategy, HybridStrategy, KeywordStrategy, MemoryRetrievalStrategy,
    RetrievalContext, VectorStrategy,
};
pub use time_stamped::estimate_tokens;
pub use tokenize::tokenize;
pub use unified_event_ledger::{
    register_event, unified_event_ledger, EventVisibility,
    UnifiedEvent, UnifiedEventLedger,
};
pub use world_knowledge::{world_knowledge, WorldFact, WorldFactCategory, WorldKnowledgeEngine};
pub use types::{Granularity, MemoryItem, MemoryType, OpenHook, RetrievalStrategy, SemanticType};
pub use user_facts::{FactLlmClient, L1RecentState, UserFact, UserFactStore, UserFactType};
pub use user_model::{
    CandidateTrait, DetectedEvidence, GoalStatus, ProjectStatus, TraitLifecycle, UserGoal,
    UserModel, UserModelManager, UserProject, UserTrait, UserTraitCategory,
    detect_strong_evidence, detect_weak_evidence,
};
pub use verifier::{verify_retrieval, VerifierLlmClient};
pub use vector_search::{cosine_similarity, should_index, MemoryVector, MemoryVectorStore};
pub use entity_extract::{extract as extract_entities, Entity, EntityType, Relation, RelationType};
pub use episode::{EpisodeIndex, EpisodeStore, EpisodeStoreData};
pub use graph_store::{FanoutResult, GraphEdge, GraphEntity, GraphStoreData, KnowledgeGraph};
pub use relational_recall::{build_relational_arm, parse_relational_query, ParsedRelationalQuery, RelationalHit, RelationalKind, RelationDirection};
pub use takes_fence::{TakesFence, TakesRow, TakesTable};
pub use topic_merger::{MergeReport, TopicMerger};
