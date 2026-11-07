//! 协调日志存储层错误。
//!
//! Rust 扩展：对应规格 durable-two-phase-commit「决策与参与者结果必须持久化」
//! 的持久化失败面（SQLite IO、schema 版本门禁、序列/协议校验）。

use std::fmt;

use super::fold_error::FoldError;

/// 协调日志存储错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogStoreError {
    /// SQLite 操作失败（含上下文说明）。
    Sqlite(String),
    /// 存储中的事件 JSON 无法反序列化：日志损坏。
    CorruptEvent {
        /// 日志键（`2pc:tx:{id}`）。
        key: String,
        /// 损坏事件序列号。
        seq: u64,
        /// 反序列化失败原因。
        reason: String,
    },
    /// 打开存储时发现未知 schema 版本。
    SchemaVersionMismatch {
        /// 存储中记录的版本。
        found: u16,
        /// 本实现支持的版本。
        expected: u16,
    },
    /// 事务标识为空，无法构造 `2pc:tx:{id}` 键。
    InvalidTransactionId {
        /// 非法的事务标识。
        transaction_id: String,
    },
    /// 事件历史违反协议不变量（写入被整体拒绝/读取失败）。
    Fold(FoldError),
}

impl fmt::Display for LogStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(message) => write!(f, "two phase log sqlite error: {message}"),
            Self::CorruptEvent { key, seq, reason } => {
                write!(f, "corrupt event in {key} at seq {seq}: {reason}")
            }
            Self::SchemaVersionMismatch { found, expected } => {
                write!(
                    f,
                    "two phase log schema version mismatch: found {found}, expected {expected}"
                )
            }
            Self::InvalidTransactionId { transaction_id } => {
                write!(f, "invalid transaction id: {transaction_id:?}")
            }
            Self::Fold(error) => write!(f, "two phase log protocol violation: {error}"),
        }
    }
}

impl std::error::Error for LogStoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Fold(error) => Some(error),
            _ => None,
        }
    }
}

impl From<rusqlite::Error> for LogStoreError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error.to_string())
    }
}

impl From<FoldError> for LogStoreError {
    fn from(error: FoldError) -> Self {
        Self::Fold(error)
    }
}
