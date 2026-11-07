//! SQLite 持久化协调日志存储（8.2 参考实现）。
//!
//! 设计上下文（design.md D6）：SQLite 事务表 + WAL/同步语义提供成熟的原
//! 子写与崩溃恢复能力；逻辑键为 `2pc:tx:{id}`，保存 schema version、事务
//! 状态、参与者、投票、决策与完成结果。
//!
//! 持久化语义：
//! - `journal_mode = WAL`：写前日志，崩溃后已提交事务可从 WAL 恢复；
//! - `synchronous = FULL`：每次提交强制 fsync WAL，进程掉电不丢已落盘决策；
//! - `(log_key, seq)` 主键 + `BEGIN IMMEDIATE` 写事务内 `max(seq)+1` 分配：
//!   事件物理顺序即协议顺序，重启后序列号继续单调递增，绝不复用；
//! - 批次追加在一个 SQLite 事务内完成：折算校验失败整批回滚，不留半批。
//!
//! Rust 扩展：对应规格 durable-two-phase-commit「决策与参与者结果必须持久化」。

use std::path::Path;
use std::time::Duration;

use parking_lot::Mutex;
use rusqlite::{params, Connection, TransactionBehavior};

use super::log_fold::fold_events;
use super::log_store::TwoPhaseLogStore;
use super::log_store_error::LogStoreError;
use super::sequenced_event::SequencedEvent;
use super::two_phase_event::TwoPhaseEvent;
use super::two_phase_log::TwoPhaseLog;
use super::two_phase_log::TWO_PHASE_LOG_SCHEMA_VERSION;

/// SQLite 持久化协调日志存储。
///
/// 内部连接以互斥锁串行化；跨进程并发由 SQLite `BEGIN IMMEDIATE` 写锁
/// 保护，序列号在写事务内重读 `max(seq)` 后分配。
pub struct SqliteTwoPhaseLogStore {
    conn: Mutex<Connection>,
}

/// 日志事件表：`(log_key, seq)` 主键保证按键有序且不重复。
const LOG_TABLE_SQL: &str = "CREATE TABLE IF NOT EXISTS two_phase_log (\
     log_key TEXT NOT NULL, \
     seq INTEGER NOT NULL, \
     event TEXT NOT NULL, \
     PRIMARY KEY (log_key, seq))";
/// 元数据表：记录日志 schema 版本，恢复时拒绝未知版本。
const META_TABLE_SQL: &str = "CREATE TABLE IF NOT EXISTS two_phase_meta (\
     meta_key TEXT PRIMARY KEY, \
     meta_value TEXT NOT NULL)";
/// 日志键前缀，与 [`TwoPhaseLog::log_key`] 冻结格式一致。
const LOG_KEY_PREFIX: &str = "2pc:tx:";

impl SqliteTwoPhaseLogStore {
    /// 打开（或创建）指定路径的 SQLite 日志文件。
    pub fn open(path: impl AsRef<Path>) -> Result<Self, LogStoreError> {
        let conn = Connection::open(path.as_ref())?;
        Self::init(conn)
    }

    /// 打开进程内的内存日志存储（用于嵌入式场景与单元测试）。
    pub fn open_in_memory() -> Result<Self, LogStoreError> {
        let conn = Connection::open_in_memory()?;
        Self::init(conn)
    }

    /// 读取当前 journal 模式；文件存储应返回 `wal`。
    pub fn journal_mode(&self) -> Result<String, LogStoreError> {
        let conn = self.conn.lock();
        Ok(conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))?)
    }

    /// 读取 synchronous 级别：0=off、1=normal、2=full、3=extra。
    pub fn synchronous_mode(&self) -> Result<u8, LogStoreError> {
        let conn = self.conn.lock();
        let value: i64 = conn.query_row("PRAGMA synchronous", [], |row| row.get(0))?;
        u8::try_from(value).map_err(|_| {
            LogStoreError::Sqlite(format!("unexpected synchronous pragma value {value}"))
        })
    }

    /// 统一初始化：连接参数、表结构与 schema 版本门禁。
    fn init(conn: Connection) -> Result<Self, LogStoreError> {
        conn.busy_timeout(Duration::from_millis(5_000))?;
        // WAL：崩溃恢复语义的基础；内存库返回 memory，不视为错误。
        let _journal_mode: String =
            conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
        // FULL：每次提交同步 WAL，外部副作用前的决策落盘才真正可靠。
        conn.execute_batch("PRAGMA synchronous = FULL;")?;
        conn.execute_batch(LOG_TABLE_SQL)?;
        conn.execute_batch(META_TABLE_SQL)?;
        // schema 版本门禁：首次写入当前版本；已存在且不匹配则拒绝打开。
        let found: Option<String> = conn
            .query_row(
                "SELECT meta_value FROM two_phase_meta WHERE meta_key = 'schema_version'",
                [],
                |row| row.get(0),
            )
            .ok();
        match found {
            None => {
                conn.execute(
                    "INSERT INTO two_phase_meta (meta_key, meta_value) VALUES ('schema_version', ?1)",
                    params![TWO_PHASE_LOG_SCHEMA_VERSION.to_string()],
                )?;
            }
            Some(raw) => {
                let parsed: u16 =
                    raw.parse()
                        .map_err(|_| LogStoreError::SchemaVersionMismatch {
                            found: 0,
                            expected: TWO_PHASE_LOG_SCHEMA_VERSION,
                        })?;
                if parsed != TWO_PHASE_LOG_SCHEMA_VERSION {
                    return Err(LogStoreError::SchemaVersionMismatch {
                        found: parsed,
                        expected: TWO_PHASE_LOG_SCHEMA_VERSION,
                    });
                }
            }
        }
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// 构造并校验持久化键 `2pc:tx:{id}`。
    fn log_key(transaction_id: &str) -> Result<String, LogStoreError> {
        if transaction_id.is_empty() {
            return Err(LogStoreError::InvalidTransactionId {
                transaction_id: transaction_id.to_string(),
            });
        }
        Ok(format!("{LOG_KEY_PREFIX}{transaction_id}"))
    }

    /// 读取指定键下按序列号升序排列的全部事件。
    fn read_events(
        conn: &Connection,
        key: &str,
    ) -> Result<Vec<(u64, TwoPhaseEvent)>, LogStoreError> {
        let mut stmt = conn
            .prepare("SELECT seq, event FROM two_phase_log WHERE log_key = ?1 ORDER BY seq ASC")?;
        let rows = stmt.query_map(params![key], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut events = Vec::new();
        for row in rows {
            let (seq, raw) = row?;
            let seq = u64::try_from(seq).map_err(|_| LogStoreError::CorruptEvent {
                key: key.to_string(),
                seq: 0,
                reason: format!("negative sequence number {seq}"),
            })?;
            let event = serde_json::from_str::<TwoPhaseEvent>(&raw).map_err(|error| {
                LogStoreError::CorruptEvent {
                    key: key.to_string(),
                    seq,
                    reason: error.to_string(),
                }
            })?;
            events.push((seq, event));
        }
        Ok(events)
    }
}

impl TwoPhaseLogStore for SqliteTwoPhaseLogStore {
    fn append(&self, transaction_id: &str, events: &[TwoPhaseEvent]) -> Result<(), LogStoreError> {
        // 空批次是调用方 BUG 信号之外的正常短路；保持幂等无副作用。
        if events.is_empty() {
            return Ok(());
        }
        let key = Self::log_key(transaction_id)?;
        let mut conn = self.conn.lock();
        // IMMEDIATE：写事务开始即取写锁，保证序列号分配串行。
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing = Self::read_events(&tx, &key)?;
        let existing_events: Vec<TwoPhaseEvent> =
            existing.into_iter().map(|(_, event)| event).collect();
        // 先校验既有历史（损坏日志在此显式暴露），再校验追加后的完整历史；
        // 任一失败整批回滚，存储不留半批。
        fold_events(transaction_id, &existing_events)?;
        let mut combined = Vec::with_capacity(existing_events.len() + events.len());
        combined.extend(existing_events.iter().cloned());
        combined.extend(events.iter().cloned());
        fold_events(transaction_id, &combined).map_err(LogStoreError::Fold)?;
        // 序列号 = 既有行数之后继续 +1：主键约束下重复/乱序插入必然失败。
        let mut next_seq = existing_events.len() as u64;
        for event in events {
            next_seq += 1;
            let raw = serde_json::to_string(event).map_err(|error| {
                LogStoreError::Sqlite(format!("serialize event failed: {error}"))
            })?;
            tx.execute(
                "INSERT INTO two_phase_log (log_key, seq, event) VALUES (?1, ?2, ?3)",
                params![
                    key,
                    i64::try_from(next_seq)
                        .map_err(|_| LogStoreError::Sqlite("sequence overflow".to_string()))?,
                    raw
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    fn load(&self, transaction_id: &str) -> Result<Option<TwoPhaseLog>, LogStoreError> {
        let key = Self::log_key(transaction_id)?;
        let conn = self.conn.lock();
        let events = Self::read_events(&conn, &key)?;
        if events.is_empty() {
            return Ok(None);
        }
        let history: Vec<TwoPhaseEvent> = events.into_iter().map(|(_, event)| event).collect();
        fold_events(transaction_id, &history)
            .map(Some)
            .map_err(LogStoreError::Fold)
    }

    fn load_events(&self, transaction_id: &str) -> Result<Vec<SequencedEvent>, LogStoreError> {
        let key = Self::log_key(transaction_id)?;
        let conn = self.conn.lock();
        Ok(Self::read_events(&conn, &key)?
            .into_iter()
            .map(|(seq, event)| SequencedEvent { seq, event })
            .collect())
    }

    fn transaction_ids(&self) -> Result<Vec<String>, LogStoreError> {
        let conn = self.conn.lock();
        let mut stmt =
            conn.prepare("SELECT DISTINCT log_key FROM two_phase_log ORDER BY log_key")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut ids = Vec::new();
        for row in rows {
            let key = row?;
            if let Some(id) = key.strip_prefix(LOG_KEY_PREFIX) {
                ids.push(id.to_string());
            }
        }
        Ok(ids)
    }
}
