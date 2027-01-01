//! Memory 向量检索 - sqlite-vec 专业向量数据库
//!
//! ## 索引
//! 使用 [`sqlite-vec`](https://github.com/asg017/sqlite-vec) 扩展:
//! - SQLite 虚拟表 `vec0`,原生 KNN 向量检索
//! - 持久化到 SQLite 数据库文件(事务安全,无需重建索引)
//! - 纯 C 实现,预编译 .dll 仅 289KB,用 `include_bytes!` 嵌入二进制
//!
//! ## 持久化
//! 路径:`%APPDATA%\Vivian\memory\vectors.db`(SQLite 数据库文件)
//! - 表 `memory_vectors`:元数据(doc_id/memory_id/content/importance/memory_type/timestamp)
//! - 虚拟表 `vec_memory`:vec0 向量索引(维度由嵌入服务决定)
//! - 维度或模型变更时自动 DROP + 重建（不同模型的向量空间不兼容）
//!
//! ## 索引策略
//! 全量索引：除 TemporaryContext 与低重要性 InnerMonologue 外，所有持久记忆
//! 均建立向量索引（召回优先；sqlite-vec 暴力 KNN 在万级向量内为毫秒级）。

use std::path::{Path, PathBuf};

use parking_lot::Mutex;

use once_cell::sync::OnceCell;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::error::{VivianError, VivianResult};
use crate::memory::types::MemoryType;

/// 向量索引准入阈值:importance >= 0.7
pub const INDEX_IMPORTANCE_THRESHOLD: f64 = 0.7;

/// vec0.dll 嵌入二进制(Windows x86_64 预编译,289KB)
#[cfg(target_arch = "x86_64")]
const VEC0_DLL: &[u8] = include_bytes!("../../vendor/sqlite-vec/vec0.dll");

/// Keep the verified file open until the process exits. Windows must not
/// replace the DLL between checking it and opening another SQLite connection.
struct VecExtension {
    path: PathBuf,
    _guard: std::fs::File,
}

static VEC_EXTENSION: OnceCell<VecExtension> = OnceCell::new();

fn prepare_vec_extension(cache: &Path, embedded: &[u8]) -> std::io::Result<VecExtension> {
    use sha2::{Digest, Sha256};
    use std::io::{Error, ErrorKind, Read};

    let version = format!("{:x}", Sha256::digest(embedded));
    let path = cache.join(version).join("vec0.dll");
    let open = || -> std::io::Result<std::fs::File> {
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(1); // FILE_SHARE_READ
        }
        let file = options.open(&path)?;
        let mut contents = Vec::with_capacity(embedded.len());
        (&file).take(embedded.len() as u64 + 1).read_to_end(&mut contents)?;
        if contents != embedded {
            return Err(Error::new(ErrorKind::InvalidData, "sqlite-vec 缓存与内置文件不一致"));
        }
        Ok(file)
    };
    let guard = match open() {
        Ok(guard) => guard,
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::InvalidData) => {
            // Another process can publish and lock the same version concurrently.
            let written = crate::utils::fs::atomic_write(&path, embedded);
            match open() {
                Ok(guard) => guard,
                Err(error) => return Err(written.err().unwrap_or(error)),
            }
        }
        Err(error) => return Err(error),
    };
    Ok(VecExtension { path, _guard: guard })
}

/// 持久化结构:元数据行
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryVector {
    pub doc_id: String,
    pub memory_id: String,
    pub content: String,
    pub embedding: Vec<f32>,
    pub importance: f64,
    pub memory_type: String,
    pub timestamp: f64,
}

/// Memory 向量存储 - 基于 sqlite-vec
///
/// 线程安全:`Connection` 不是 Sync,用 `Mutex` 保护。
/// 持久化:SQLite 数据库文件,事务安全,启动即用(无需重建索引)。
pub struct MemoryVectorStore {
    conn: Mutex<Connection>,
    dimension: usize,
    /// 当前嵌入模型 ID（写入向量时记录，用于模型切换后的增量/断点续传重建）
    model_name: String,
    /// 外部向量库模式：Some 时所有向量操作走 Qdrant，否则使用内置 sqlite-vec。
    /// `conn` 仍保留（仅用于持久化 dimension/model 元数据与模型切换检测）。
    qdrant: Option<super::qdrant::QdrantClient>,
    /// 外部集合名
    collection: String,
}

impl MemoryVectorStore {
    pub fn new(persistence_path: PathBuf, dimension: usize, model_name: &str) -> VivianResult<Self> {
        Self::open(persistence_path, dimension, model_name, None)
    }

    pub fn load_from(path: &Path, dimension: usize, model_name: &str) -> VivianResult<Self> {
        Self::open(path.to_path_buf(), dimension, model_name, None)
    }

    /// 按配置打开向量库：`config.source == "external"` 时使用外部 Qdrant，否则内置 sqlite-vec。
    pub fn open_configured(
        persistence_path: PathBuf,
        dimension: usize,
        model_name: &str,
        config: &crate::config::manager::VectorStoreConfig,
    ) -> VivianResult<Self> {
        let external = if config.source == "external" && !config.external_url.trim().is_empty() {
            Some(super::qdrant::QdrantClient::new(
                config.external_url.trim().to_string(),
                config.api_key.trim().to_string(),
            ))
        } else {
            None
        };
        Self::open(
            persistence_path,
            dimension,
            model_name,
            external.map(|q| (q, config)),
        )
    }

    fn open(
        persistence_path: PathBuf,
        dimension: usize,
        model_name: &str,
        external: Option<(super::qdrant::QdrantClient, &crate::config::manager::VectorStoreConfig)>,
    ) -> VivianResult<Self> {
        if let Some(parent) = persistence_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| VivianError::Memory(format!("创建向量目录失败: {e}")))?;
        }

        let conn = Connection::open_with_flags(
            &persistence_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
                | rusqlite::OpenFlags::SQLITE_OPEN_CREATE
                | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| VivianError::Memory(format!("打开 SQLite 失败: {e}")))?;

        crate::utils::sqlite::configure(&conn, crate::utils::sqlite::DataClass::Derived)
            .map_err(|e| VivianError::Memory(format!("设置向量数据库参数失败: {e}")))?;

        // 元数据表（始终存在，用于持久化 dimension/model 与模型切换检测）
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS vector_meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );",
        )
        .map_err(|e| VivianError::Memory(format!("创建元数据表失败: {e}")))?;

        // 检测维度/模型变更（两者都会使向量空间不兼容，需重建）
        let stored_dim = Self::get_stored_dimension(&conn)?;
        let stored_model = Self::get_stored_model(&conn)?;
        let needs_rebuild = match (&stored_dim, &stored_model) {
            (Some(stored), _) if *stored != dimension => {
                tracing::warn!("向量维度变更: {} → {},重建索引", stored, dimension);
                true
            }
            (_, Some(stored)) if stored != model_name => {
                tracing::warn!("嵌入模型变更: {} → {},重建索引", stored, model_name);
                true
            }
            _ => false,
        };

        // 外部模式：模型/维度变更时 drop 集合；随后确保集合存在
        let (qdrant, collection) = match external {
            Some((client, cfg)) => {
                let collection = if cfg.collection.trim().is_empty() {
                    "vivian_memories".to_string()
                } else {
                    cfg.collection.trim().to_string()
                };
                if needs_rebuild {
                    let _ = client.drop_collection(&collection);
                }
                client.ensure_collection(&collection, dimension, cfg.hnsw_m, cfg.ef_construction)?;
                (Some(client), collection)
            }
            None => {
                // 本地模式：加载 vec0 扩展，检测重建时 DROP 旧表
                Self::load_vec_extension(&conn)?;
                if needs_rebuild {
                    conn.execute_batch("DROP TABLE IF EXISTS memory_vectors; DROP TABLE IF EXISTS vec_memory;")
                        .map_err(|e| VivianError::Memory(format!("DROP 旧表失败: {e}")))?;
                }
                conn.execute_batch(
                    "CREATE TABLE IF NOT EXISTS memory_vectors (
                        doc_id TEXT PRIMARY KEY,
                        memory_id TEXT NOT NULL,
                        content TEXT NOT NULL,
                        importance REAL NOT NULL,
                        memory_type TEXT NOT NULL,
                        timestamp REAL NOT NULL,
                        model TEXT NOT NULL DEFAULT ''
                    );
                    CREATE INDEX IF NOT EXISTS idx_memory_id ON memory_vectors(memory_id);",
                )
                .map_err(|e| VivianError::Memory(format!("创建元数据表失败: {e}")))?;
                // 旧库升级：补齐 model 列
                Self::ensure_model_column(&conn)?;
                let create_vec_sql = format!(
                    "CREATE VIRTUAL TABLE IF NOT EXISTS vec_memory USING vec0(embedding float[{}] distance_metric=cosine, doc_id text);",
                    dimension
                );
                let stored_metric = Self::get_stored_metric(&conn)?;
                let existing_vec_sql: Option<String> = conn
                    .query_row(
                        "SELECT sql FROM sqlite_master WHERE type='table' AND name='vec_memory'",
                        [],
                        |row| row.get(0),
                    )
                    .ok();
                let needs_metric_migration = !needs_rebuild
                    && existing_vec_sql
                        .as_deref()
                        .map(|sql| !sql.to_ascii_lowercase().contains("distance_metric=cosine"))
                        .unwrap_or(false)
                    && stored_metric.as_deref() != Some("cosine");

                if needs_metric_migration {
                    Self::migrate_vec_memory_to_cosine(&conn, dimension)?;
                } else {
                    conn.execute_batch(&create_vec_sql)
                        .map_err(|e| VivianError::Memory(format!("创建 vec0 虚拟表失败: {e}")))?;
                }
                (None, String::new())
            }
        };

        // 存储当前维度、模型名与距离度量
        conn.execute(
            "INSERT OR REPLACE INTO vector_meta(key, value) VALUES('dimension', ?1)",
            [dimension.to_string()],
        )
        .map_err(|e| VivianError::Memory(format!("存储维度失败: {e}")))?;
        conn.execute(
            "INSERT OR REPLACE INTO vector_meta(key, value) VALUES('model', ?1)",
            [model_name.to_string()],
        )
        .map_err(|e| VivianError::Memory(format!("存储模型名失败: {e}")))?;
        conn.execute(
            "INSERT OR REPLACE INTO vector_meta(key, value) VALUES('metric', 'cosine')",
            [],
        )
        .map_err(|e| VivianError::Memory(format!("存储距离度量失败: {e}")))?;

        Ok(Self {
            conn: Mutex::new(conn),
            dimension,
            model_name: model_name.to_string(),
            qdrant,
            collection,
        })
    }

    #[cfg(not(target_arch = "x86_64"))]
    fn load_vec_extension(_conn: &Connection) -> VivianResult<()> {
        Err(VivianError::Memory("未提供适用于此架构的内置 sqlite-vec 扩展".into()))
    }

    #[cfg(target_arch = "x86_64")]
    fn load_vec_extension(conn: &Connection) -> VivianResult<()> {
        let extension = VEC_EXTENSION.get_or_try_init(|| {
            prepare_vec_extension(&std::env::temp_dir().join("vivian_vec0"), VEC0_DLL)
                .map_err(|e| VivianError::Memory(format!("准备 vec0.dll 失败: {e}")))
        })?;

        // Pass the exact verified file, including its extension.
        unsafe {
            conn.load_extension(&extension.path, None)
                .map_err(|e| VivianError::Memory(format!("加载 vec0 扩展失败: {e}")))?;
        }
        tracing::info!("[sqlite-vec] vec0 扩展加载成功");
        Ok(())
    }

    /// 读取已存储的维度
    fn get_stored_dimension(conn: &Connection) -> VivianResult<Option<usize>> {
        let table_exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='vector_meta')",
                [],
                |row| row.get(0),
            )
            .unwrap_or(false);
        if !table_exists {
            return Ok(None);
        }
        let dim_str: Option<String> = conn
            .query_row(
                "SELECT value FROM vector_meta WHERE key='dimension'",
                [],
                |row| row.get(0),
            )
            .ok();
        Ok(dim_str.and_then(|s| s.parse().ok()))
    }

    /// 旧库升级：为 memory_vectors 表补齐 model 列（老版本无此列），并确保索引存在
    fn ensure_model_column(conn: &Connection) -> VivianResult<()> {
        let has_model: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('memory_vectors') WHERE name='model'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .map(|n| n > 0)
            .unwrap_or(false);
        if !has_model {
            conn.execute(
                "ALTER TABLE memory_vectors ADD COLUMN model TEXT NOT NULL DEFAULT ''",
                [],
            )
            .map_err(|e| VivianError::Memory(format!("补列 model 失败: {e}")))?;
            tracing::info!("[sqlite-vec] 已为旧库 memory_vectors 补齐 model 列");
        }
        // 无论新旧库都确保 model 索引存在（在列就绪后创建，避免旧库建索引时报 no such column）
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_memory_model ON memory_vectors(model)",
            [],
        )
        .map_err(|e| VivianError::Memory(format!("创建 model 索引失败: {e}")))?;
        Ok(())
    }

    /// 读取已存储的嵌入模型名（用于检测模型变更）
    fn get_stored_model(conn: &Connection) -> VivianResult<Option<String>> {
        let table_exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='vector_meta')",
                [],
                |row| row.get(0),
            )
            .unwrap_or(false);
        if !table_exists {
            return Ok(None);
        }
        let model_str: Option<String> = conn
            .query_row(
                "SELECT value FROM vector_meta WHERE key='model'",
                [],
                |row| row.get(0),
            )
            .ok();
        Ok(model_str)
    }

    /// 读取已存储的距离度量
    fn get_stored_metric(conn: &Connection) -> VivianResult<Option<String>> {
        let table_exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='vector_meta')",
                [],
                |row| row.get(0),
            )
            .unwrap_or(false);
        if !table_exists {
            return Ok(None);
        }
        let metric: Option<String> = conn
            .query_row(
                "SELECT value FROM vector_meta WHERE key='metric'",
                [],
                |row| row.get(0),
            )
            .ok();
        Ok(metric)
    }

    /// 无损迁移旧版默认 L2 距离的 `vec_memory` 虚拟表到 `distance_metric=cosine`。
    ///
    /// 保留原有 `(doc_id, embedding)` 向量数据，避免用户升级后丢失索引或重复调远程嵌入 API。
    fn migrate_vec_memory_to_cosine(conn: &Connection, dimension: usize) -> VivianResult<()> {
        let existing_rows: Vec<(String, Vec<u8>)> = {
            let mut stmt = conn
                .prepare("SELECT doc_id, embedding FROM vec_memory")
                .map_err(|e| VivianError::Memory(format!("迁移读取旧 vec_memory 失败: {e}")))?;
            let iter = stmt
                .query_map([], |row| {
                    let doc_id: String = row.get(0)?;
                    let emb: Vec<u8> = row.get(1)?;
                    Ok((doc_id, emb))
                })
                .map_err(|e| VivianError::Memory(format!("迁移查询旧 vec_memory 失败: {e}")))?;
            iter.filter_map(|r| r.ok()).collect()
        };

        let expected_bytes = dimension * std::mem::size_of::<f32>();
        let create_vec_sql = format!(
            "CREATE VIRTUAL TABLE vec_memory USING vec0(embedding float[{}] distance_metric=cosine, doc_id text);",
            dimension
        );

        let tx = conn
            .unchecked_transaction()
            .map_err(|e| VivianError::Memory(format!("开启 vec_memory 迁移事务失败: {e}")))?;
        tx.execute_batch("DROP TABLE IF EXISTS vec_memory;")
            .map_err(|e| VivianError::Memory(format!("迁移删除旧 vec_memory 失败: {e}")))?;
        tx.execute_batch(&create_vec_sql)
            .map_err(|e| VivianError::Memory(format!("迁移重建 cosine vec_memory 失败: {e}")))?;
        {
            let mut insert_stmt = tx
                .prepare("INSERT INTO vec_memory(embedding, doc_id) VALUES(?1, ?2)")
                .map_err(|e| VivianError::Memory(format!("迁移准备写入失败: {e}")))?;
            for (doc_id, emb) in &existing_rows {
                if emb.len() == expected_bytes {
                    insert_stmt
                        .execute(rusqlite::params![emb, doc_id])
                        .map_err(|e| VivianError::Memory(format!("迁移回写向量失败: {e}")))?;
                }
            }
        }
        tx.commit()
            .map_err(|e| VivianError::Memory(format!("提交 vec_memory 迁移事务失败: {e}")))?;
        tracing::info!(
            "[sqlite-vec] 已将旧 L2 vec_memory 无损迁移为 distance_metric=cosine（保留 {} 条向量）",
            existing_rows.len()
        );
        Ok(())
    }

    /// 批量读取指定 `memory_id` 的本地向量（供话题聚类等无需重调嵌入 API 的离线任务复用）。
    pub fn get_embeddings_for_memories(
        &self,
        memory_ids: &[String],
    ) -> std::collections::HashMap<String, Vec<f32>> {
        let mut out = std::collections::HashMap::new();
        if memory_ids.is_empty() || self.qdrant.is_some() {
            return out;
        }
        let conn = self.conn.lock();
        let expected_bytes = self.dimension * std::mem::size_of::<f32>();
        let mut stmt = match conn.prepare(
            "SELECT v.embedding FROM memory_vectors m
             JOIN vec_memory v ON m.doc_id = v.doc_id
             WHERE m.memory_id = ?1
             ORDER BY CASE WHEN m.doc_id = m.memory_id THEN 0 ELSE 1 END
             LIMIT 1",
        ) {
            Ok(s) => s,
            Err(e) => {
                tracing::debug!("[sqlite-vec] 准备读取向量失败: {e}");
                return out;
            }
        };
        for mid in memory_ids {
            if let Ok(bytes) = stmt.query_row([mid], |row| row.get::<_, Vec<u8>>(0)) {
                if bytes.len() == expected_bytes {
                    let floats: Vec<f32> = bytes
                        .chunks_exact(4)
                        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                        .collect();
                    out.insert(mid.clone(), floats);
                }
            }
        }
        out
    }

    pub fn dimension(&self) -> usize {
        self.dimension
    }

    pub fn len(&self) -> usize {
        if let Some(q) = &self.qdrant {
            return q.count_points(&self.collection).unwrap_or(0);
        }
        let conn = self.conn.lock();
        conn.query_row("SELECT COUNT(*) FROM memory_vectors", [], |row| row.get(0))
            .unwrap_or(0)
    }

    /// 返回向量库中所有 doc_id（用于孤儿向量清理）
    pub fn all_doc_ids(&self) -> Vec<String> {
        if let Some(q) = &self.qdrant {
            return match q.scroll_doc_ids(&self.collection) {
                Ok(rows) => rows.into_iter().map(|(doc_id, _, _)| doc_id).collect(),
                Err(_) => Vec::new(),
            };
        }
        let conn = self.conn.lock();
        let mut stmt = match conn.prepare("SELECT doc_id FROM memory_vectors") {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        stmt.query_map([], |row| row.get::<_, String>(0))
            .ok()
            .map(|rows| rows.filter_map(|r| r.ok()).collect())
            .unwrap_or_default()
    }

    /// 返回已由指定模型嵌入的 doc_id 集合（用于增量/断点续传重建：跳过已用当前模型嵌入的条目）
    pub fn doc_ids_with_model(&self, model: &str) -> std::collections::HashSet<String> {
        if let Some(q) = &self.qdrant {
            return match q.scroll_doc_ids(&self.collection) {
                Ok(rows) => rows
                    .into_iter()
                    .filter(|(_, _, m)| m == model)
                    .map(|(doc_id, _, _)| doc_id)
                    .collect(),
                Err(_) => std::collections::HashSet::new(),
            };
        }
        let conn = self.conn.lock();
        let mut stmt = match conn.prepare("SELECT doc_id FROM memory_vectors WHERE model=?1") {
            Ok(s) => s,
            Err(_) => return std::collections::HashSet::new(),
        };
        stmt.query_map([model], |row| row.get::<_, String>(0))
            .ok()
            .map(|rows| rows.filter_map(|r| r.ok()).collect())
            .unwrap_or_default()
    }

    /// 当前模型的标识（供增量重建判定）
    pub fn model(&self) -> &str {
        &self.model_name
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 添加/更新向量(事务原子操作)
    pub fn add(&self, vec: MemoryVector) -> VivianResult<()> {
        if let Some(q) = &self.qdrant {
            return q.upsert_points(&self.collection, std::slice::from_ref(&vec), &self.model_name);
        }
        let conn = self.conn.lock();
        let dim = self.dimension;

        // 序列化向量为字节(blob)
        let emb_bytes: Vec<u8> = vec
            .embedding
            .iter()
            .flat_map(|f| f.to_le_bytes())
            .collect();

        let tx = conn.unchecked_transaction().ok();
        conn.execute(
            "INSERT OR REPLACE INTO memory_vectors(doc_id, memory_id, content, importance, memory_type, timestamp, model)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![
                vec.doc_id,
                vec.memory_id,
                vec.content,
                vec.importance,
                vec.memory_type,
                vec.timestamp,
                self.model_name,
            ],
        )
        .map_err(|e| VivianError::Tool(format!("向量插入失败: {}", e)))?;
        // 先删除该 doc_id 已有的向量行，避免 vec0 表因 INSERT OR REPLACE 不按 doc_id 去重
        // 而在反复重建时累积重复行（尤其 IndexDrift 周期性全量重建场景）。
        conn.execute("DELETE FROM vec_memory WHERE doc_id=?1", [&vec.doc_id])
            .map_err(|e| VivianError::Tool(format!("向量清理失败: {}", e)))?;
        conn.execute(
            "INSERT OR REPLACE INTO vec_memory(rowid, embedding, doc_id)
             VALUES((SELECT rowid FROM memory_vectors WHERE doc_id=?1), ?2, ?1)",
            rusqlite::params![vec.doc_id, emb_bytes],
        )
        .map_err(|e| VivianError::Tool(format!("向量插入失败: {}", e)))?;
        if let Some(t) = tx {
            t.commit()
                .map_err(|e| VivianError::Tool(format!("事务提交失败: {}", e)))?;
        }
        let _ = dim;
        Ok(())
    }

    /// 批量添加向量：单事务写入全部行，供播种/补建/全量重建使用，
    /// 避免逐条提交事务的开销（96 条种子从 96 次事务降为 1 次）。
    /// 返回成功写入的条数。
    pub fn add_batch(&self, vecs: &[MemoryVector]) -> VivianResult<usize> {
        if vecs.is_empty() {
            return Ok(0);
        }
        if let Some(q) = &self.qdrant {
            q.upsert_points(&self.collection, vecs, &self.model_name)?;
            return Ok(vecs.len());
        }
        let conn = self.conn.lock();

        let tx = conn
            .unchecked_transaction()
            .map_err(|e| VivianError::Tool(format!("开启批量事务失败: {}", e)))?;
        let mut count = 0usize;
        for vec in vecs {
            let emb_bytes: Vec<u8> = vec.embedding.iter().flat_map(|f| f.to_le_bytes()).collect();
            conn.execute(
                "INSERT OR REPLACE INTO memory_vectors(doc_id, memory_id, content, importance, memory_type, timestamp, model)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                rusqlite::params![
                    vec.doc_id,
                    vec.memory_id,
                    vec.content,
                    vec.importance,
                    vec.memory_type,
                    vec.timestamp,
                    self.model_name,
                ],
            )
            .map_err(|e| VivianError::Tool(format!("批量向量插入失败: {}", e)))?;
            conn.execute("DELETE FROM vec_memory WHERE doc_id=?1", [&vec.doc_id])
                .map_err(|e| VivianError::Tool(format!("向量清理失败: {}", e)))?;
            conn.execute(
                "INSERT OR REPLACE INTO vec_memory(rowid, embedding, doc_id)
                 VALUES((SELECT rowid FROM memory_vectors WHERE doc_id=?1), ?2, ?1)",
                rusqlite::params![vec.doc_id, emb_bytes],
            )
            .map_err(|e| VivianError::Tool(format!("批量向量插入失败: {}", e)))?;
            count += 1;
        }
        tx.commit()
            .map_err(|e| VivianError::Tool(format!("批量事务提交失败: {}", e)))?;
        Ok(count)
    }

    pub fn delete(&self, doc_id: &str) -> VivianResult<()> {
        if let Some(q) = &self.qdrant {
            return q.delete_points(&self.collection, &[doc_id.to_string()]);
        }
        let conn = self.conn.lock();
        let rowid: i64 = match conn
            .query_row(
                "SELECT rowid FROM memory_vectors WHERE doc_id=?1",
                [doc_id],
                |row| row.get(0),
            )
            .ok()
        {
            Some(r) => r,
            None => return Ok(()),
        };
        conn.execute("DELETE FROM vec_memory WHERE rowid=?1", [rowid])
            .map_err(|e| VivianError::Tool(format!("向量删除失败: {}", e)))?;
        conn.execute("DELETE FROM memory_vectors WHERE doc_id=?1", [doc_id])
            .map_err(|e| VivianError::Tool(format!("向量删除失败: {}", e)))?;
        Ok(())
    }

    /// 彻底移除某 doc_id 的所有向量行（含 vec0 表可能存在的重复行）与元数据。
    /// 用于孤儿向量清理，避免历史重建造成的重复行残留。
    pub fn remove(&self, doc_id: &str) -> VivianResult<()> {
        if let Some(q) = &self.qdrant {
            return q.delete_points(&self.collection, &[doc_id.to_string()]);
        }
        let conn = self.conn.lock();
        conn.execute("DELETE FROM vec_memory WHERE doc_id=?1", [doc_id])
            .map_err(|e| VivianError::Tool(format!("向量删除失败: {}", e)))?;
        conn.execute("DELETE FROM memory_vectors WHERE doc_id=?1", [doc_id])
            .map_err(|e| VivianError::Tool(format!("向量删除失败: {}", e)))?;
        Ok(())
    }

    pub fn delete_by_memory_id(&self, memory_id: &str) -> bool {
        if let Some(q) = &self.qdrant {
            // 滚动所有点，按 payload.memory_id 过滤后删除
            let doc_ids: Vec<String> = match q.scroll_doc_ids(&self.collection) {
                Ok(rows) => rows
                    .into_iter()
                    .filter(|(_, m, _)| m == memory_id)
                    .map(|(doc_id, _, _)| doc_id)
                    .collect(),
                Err(_) => Vec::new(),
            };
            if doc_ids.is_empty() {
                return false;
            }
            return q.delete_points(&self.collection, &doc_ids).is_ok();
        }
        let conn = self.conn.lock();
        let doc_ids: Vec<String> = {
            let mut stmt = conn
                .prepare("SELECT doc_id FROM memory_vectors WHERE memory_id=?1")
                .ok();
            match &mut stmt {
                Some(s) => s
                    .query_map([memory_id], |row| row.get(0))
                    .ok()
                    .map(|rows| rows.filter_map(|r| r.ok()).collect())
                    .unwrap_or_default(),
                None => return false,
            }
        };
        let mut any_deleted = false;
        for doc_id in doc_ids {
            let rowid: Option<i64> = conn
                .query_row(
                    "SELECT rowid FROM memory_vectors WHERE doc_id=?1",
                    [&doc_id],
                    |row| row.get(0),
                )
                .ok();
            if let Some(r) = rowid {
                let _ = conn.execute("DELETE FROM vec_memory WHERE rowid=?1", [r]);
            }
            if conn
                .execute("DELETE FROM memory_vectors WHERE doc_id=?1", [&doc_id])
                .unwrap_or(0)
                > 0
            {
                any_deleted = true;
            }
        }
        any_deleted
    }

    pub fn clear(&self) -> VivianResult<()> {
        if let Some(q) = &self.qdrant {
            return q.clear_points(&self.collection);
        }
        let conn = self.conn.lock();
        conn.execute("DELETE FROM memory_vectors", [])
            .map_err(|e| VivianError::Tool(format!("向量清空失败: {}", e)))?;
        conn.execute("DELETE FROM vec_memory", [])
            .map_err(|e| VivianError::Tool(format!("向量清空失败: {}", e)))?;
        Ok(())
    }

    /// KNN 向量检索
    ///
    /// 返回 `(doc_id, memory_id, score)` 列表,按分数降序排列,最多 `k` 个。
    /// 分数为余弦相似度(sqlite-vec 的 vec_distance_cosine 返回的是距离,转换为相似度)。
    pub fn search(&self, query: &[f32], k: usize) -> Vec<(String, String, f64)> {
        if query.len() != self.dimension {
            return Vec::new();
        }
        if let Some(q) = &self.qdrant {
            return q.search(&self.collection, query, k, None).unwrap_or_default();
        }

        let conn = self.conn.lock();
        let query_bytes: Vec<u8> = query.iter().flat_map(|f| f.to_le_bytes()).collect();

        let sql = "SELECT v.doc_id, m.memory_id, v.distance
                   FROM vec_memory v
                   JOIN memory_vectors m ON v.doc_id = m.doc_id
                   WHERE v.embedding MATCH ?1
                   AND k = ?2
                   ORDER BY v.distance";

        let mut stmt = match conn.prepare(sql) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("[sqlite-vec] 查询准备失败: {e}");
                return Vec::new();
            }
        };

        let rows = stmt
            .query_map(rusqlite::params![query_bytes, k as i64], |row| {
                let doc_id: String = row.get(0)?;
                let memory_id: String = row.get(1)?;
                let distance: f64 = row.get(2)?;
                // cosine distance ∈ [0, 2], 转换为相似度 ∈ [-1, 1]
                let similarity = 1.0 - distance;
                Ok((doc_id, memory_id, similarity))
            })
            .ok();

        let mut results: Vec<(String, String, f64)> = rows
            .map(|rows| rows.filter_map(|r| r.ok()).collect())
            .unwrap_or_default();

        // 过滤相似度 <= 0 的结果
        results.retain(|(_, _, s)| *s > 0.0);
        results
    }

    pub fn save_to(&self) -> VivianResult<()> {
        // 外部模式：Qdrant 服务端自动持久化，无需本地落盘
        if self.qdrant.is_some() {
            return Ok(());
        }
        // SQLite 自动持久化,无需显式 save
        // WAL 模式下 checkpoint 确保数据落盘
        let conn = self.conn.lock();
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .map_err(|e| VivianError::Memory(format!("WAL checkpoint 失败: {e}")))?;
        Ok(())
    }

    pub fn deleted_count(&self) -> usize {
        0 // sqlite-vec / Qdrant 物理删除,无需标记
    }

    pub fn rebuild_index(&self) {
        // 本地 sqlite-vec 与外部 Qdrant(HNSW) 均自动维护索引,无需重建
        tracing::debug!("[vector] 索引由数据库自动维护,无需重建");
    }

    /// 后端类型（供日志/诊断区分）
    pub fn backend_name(&self) -> &'static str {
        if self.qdrant.is_some() {
            "qdrant"
        } else {
            "sqlite-vec"
        }
    }
}

/// 判断记忆是否应建立向量索引
///
/// 全量索引策略：除 TemporaryContext（纯临时上下文）与 InnerMonologue（高频
/// 主观内心流，低重要性时噪声多）外，所有持久记忆一律入向量库。窄准入
/// （imp≥0.7 白名单）曾导致两类召回损失：日常对话记忆（imp 0.25-0.6）从不
/// 进入向量检索；播种全量写入的种子向量被 IndexDrift 按"孤儿"误删。
pub fn should_index(importance: f64, memory_type: &MemoryType) -> bool {
    match memory_type {
        MemoryType::TemporaryContext => false,
        MemoryType::InnerMonologue => importance >= INDEX_IMPORTANCE_THRESHOLD,
        _ => true,
    }
}

/// 余弦相似度(保留用于回退路径)
pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f64 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    let na: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let nb: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if na == 0.0 || nb == 0.0 {
        return 0.0;
    }
    (dot / (na * nb)) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vec_cache_separates_versions_and_repairs_invalid_bytes_before_loading() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = dir.path().join("vec0.dll");
        std::fs::write(&legacy, "unversioned").unwrap();
        let old = prepare_vec_extension(dir.path(), b"v1").unwrap();
        let current = prepare_vec_extension(dir.path(), b"v2").unwrap();
        assert_ne!(old.path, current.path);
        assert_eq!(std::fs::read(&legacy).unwrap(), b"unversioned");
        let path = current.path.clone();
        assert_eq!(prepare_vec_extension(dir.path(), b"v2").unwrap().path, path);
        #[cfg(windows)]
        assert!(std::fs::write(&path, b"XX").is_err());
        drop(current);
        std::fs::write(&path, b"XX").unwrap();
        let repaired = prepare_vec_extension(dir.path(), b"v2").unwrap();
        assert_eq!(std::fs::read(&repaired.path).unwrap(), b"v2");
    }

    fn make_vec(doc_id: &str, memory_id: &str, emb: Vec<f32>) -> MemoryVector {
        MemoryVector {
            doc_id: doc_id.to_string(),
            memory_id: memory_id.to_string(),
            content: format!("content-{doc_id}"),
            embedding: emb,
            importance: 0.8,
            memory_type: "preference".to_string(),
            timestamp: 0.0,
        }
    }

    #[test]
    fn test_should_index_by_importance() {
        // 全量策略：普通类型不论重要性一律索引
        assert!(should_index(0.1, &MemoryType::General));
        assert!(should_index(0.3, &MemoryType::ShortTerm));
        assert!(should_index(0.95, &MemoryType::ShortTerm));
    }

    #[test]
    fn test_should_index_by_type() {
        assert!(should_index(0.1, &MemoryType::Preference));
        assert!(should_index(0.1, &MemoryType::ImportantEvent));
        assert!(should_index(0.1, &MemoryType::Knowledge));
        assert!(should_index(0.1, &MemoryType::General));
        assert!(should_index(0.25, &MemoryType::ShortTerm));
        // TemporaryContext 永不索引；InnerMonologue 仅高重要性时索引
        assert!(!should_index(0.9, &MemoryType::TemporaryContext));
        assert!(!should_index(0.3, &MemoryType::InnerMonologue));
        assert!(should_index(0.8, &MemoryType::InnerMonologue));
    }

    #[test]
    fn test_add_batch_atomic_write() {
        let path = std::env::temp_dir().join(format!("vec_batch_{}.db", uuid::Uuid::new_v4()));
        let dim = 4usize;
        let store = MemoryVectorStore::new(path.clone(), dim, "hashing-test").unwrap();
        let vecs: Vec<MemoryVector> = (0..5)
            .map(|i| make_vec(&format!("doc{i}"), &format!("mem{i}"), vec![i as f32, 1.0, 0.0, 0.0]))
            .collect();
        let n = store.add_batch(&vecs).unwrap();
        assert_eq!(n, 5);
        assert_eq!(store.len(), 5);
        // 重复写入同 doc_id 不产生重复行（INSERT OR REPLACE + doc_id 去重）
        let n2 = store.add_batch(&vecs).unwrap();
        assert_eq!(n2, 5);
        assert_eq!(store.len(), 5);
        // KNN 可命中
        let hits = store.search(&[4.0, 1.0, 0.0, 0.0], 3);
        assert!(!hits.is_empty());
        assert_eq!(hits[0].0, "doc4");
        drop(store);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_cosine_distance_metric_accuracy() {
        let path = std::env::temp_dir().join(format!("vec_cosine_{}.db", uuid::Uuid::new_v4()));
        let store = MemoryVectorStore::new(path.clone(), 2, "hashing-test").unwrap();
        // 单位向量 (1, 0) 与 (0.8, 0.6) 的真实余弦相似度为 0.8；
        // 若表误用 L2 距离，distance = sqrt(0.04 + 0.36) = 0.6325，1 - distance = 0.3675，误差极大。
        store.add(make_vec("d1", "m1", vec![0.8, 0.6])).unwrap();
        // 反方向夹角 60°：(0.5, 0.8660254)，真实 cos = 0.5；L2 下 1 - 1.0 = 0.0 会被误杀！
        store.add(make_vec("d2", "m2", vec![0.5, 0.8660254])).unwrap();

        let hits = store.search(&[1.0, 0.0], 5);
        assert_eq!(hits.len(), 2, "60° 夹角向量在 cosine 度量下不应被误过滤: {hits:?}");
        assert_eq!(hits[0].0, "d1");
        assert!((hits[0].2 - 0.8).abs() < 1e-4, "期望 cos≈0.8, 实际 {}", hits[0].2);
        assert_eq!(hits[1].0, "d2");
        assert!((hits[1].2 - 0.5).abs() < 1e-4, "期望 cos≈0.5, 实际 {}", hits[1].2);

        let embs = store.get_embeddings_for_memories(&["m1".to_string(), "m2".to_string()]);
        assert_eq!(embs.len(), 2);
        assert!((embs["m1"][0] - 0.8).abs() < 1e-6);

        drop(store);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_legacy_l2_table_migrates_to_cosine_preserving_vectors() {
        let path = std::env::temp_dir().join(format!("vec_migrate_{}.db", uuid::Uuid::new_v4()));
        // 1. 模拟老版本：创建无 distance_metric=cosine 的 vec_memory 表并写入向量
        {
            let conn = Connection::open(&path).unwrap();
            MemoryVectorStore::load_vec_extension(&conn).unwrap();
            conn.execute_batch(
                "CREATE TABLE vector_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 INSERT INTO vector_meta(key, value) VALUES('dimension', '2');
                 INSERT INTO vector_meta(key, value) VALUES('model', 'hashing-test');
                 CREATE TABLE memory_vectors (
                     doc_id TEXT PRIMARY KEY,
                     memory_id TEXT NOT NULL,
                     content TEXT NOT NULL,
                     importance REAL NOT NULL,
                     memory_type TEXT NOT NULL,
                     timestamp REAL NOT NULL,
                     model TEXT NOT NULL DEFAULT ''
                 );
                 CREATE VIRTUAL TABLE vec_memory USING vec0(embedding float[2], doc_id text);",
            )
            .unwrap();
            let emb_bytes: Vec<u8> = [0.5_f32, 0.8660254_f32]
                .iter()
                .flat_map(|f| f.to_le_bytes())
                .collect();
            conn.execute(
                "INSERT INTO memory_vectors(doc_id, memory_id, content, importance, memory_type, timestamp, model)
                 VALUES('legacy1', 'mem_legacy1', 'old fact', 0.8, 'preference', 1.0, 'hashing-test')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO vec_memory(embedding, doc_id) VALUES(?1, 'legacy1')",
                rusqlite::params![emb_bytes],
            )
            .unwrap();
        }

        // 2. 用新版 MemoryVectorStore 打开，触发无损迁移
        let store = MemoryVectorStore::new(path.clone(), 2, "hashing-test").unwrap();
        assert_eq!(store.len(), 1, "迁移后原向量数量必须保留");
        let hits = store.search(&[1.0, 0.0], 3);
        assert_eq!(hits.len(), 1, "迁移为 cosine 后 60° 向量应能被召回");
        assert_eq!(hits[0].1, "mem_legacy1");
        assert!((hits[0].2 - 0.5).abs() < 1e-4, "迁移后应返回真实 cos≈0.5, 实际 {}", hits[0].2);

        drop(store);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_cosine_similarity_edge_cases() {
        assert_eq!(cosine_similarity(&[], &[]), 0.0);
        assert_eq!(cosine_similarity(&[1.0], &[1.0, 2.0]), 0.0);
        assert_eq!(cosine_similarity(&[0.0], &[0.0]), 0.0);
        assert!((cosine_similarity(&[1.0, 0.0], &[1.0, 0.0]) - 1.0).abs() < 1e-6);
    }
}
