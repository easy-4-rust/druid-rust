//! 协调器错误面。
//!
//! Rust 扩展：对应规格 durable-two-phase-commit「Mixed 状态禁止以再次提交
//! 探测」的拒绝路径与协调流程的前置条件失败。

use std::fmt;

use super::global_decision::GlobalDecision;
use super::log_store_error::LogStoreError;
use super::transaction_diagnostics::TransactionDiagnostics;

/// 协调器操作错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoordinatorError {
    /// 协调日志存储失败。
    Log(LogStoreError),
    /// 指定事务在日志中不存在。
    TransactionNotFound {
        /// 事务标识。
        transaction_id: String,
    },
    /// 决策已落盘，禁止重复决策；重放必须走 `recover` 幂等路径。
    AlreadyDecided {
        /// 已落盘的决策。
        decision: GlobalDecision,
    },
    /// commit 前置条件不满足（存在未完成 prepare 投票的参与者）。
    NotPrepared {
        /// 当前协调器事务状态。
        state: super::transaction_state::TransactionState,
    },
    /// Mixed/矛盾证据状态下拒绝再次 commit（或 rollback）探测；
    /// 附带可诊断的未决状态与所需核验步骤。
    MixedCommitForbidden(Box<TransactionDiagnostics>),
    /// 恢复重放要求联系的参与者当前未连接。
    ParticipantNotConnected {
        /// 缺失的参与者名。
        name: String,
    },
    /// 裁决输入非法（未知参与者、覆盖已确认状态或目标不是收敛状态）。
    InvalidAdjudication {
        /// 拒绝原因。
        reason: String,
    },
}

impl fmt::Display for CoordinatorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Log(error) => write!(f, "coordinator log store failed: {error}"),
            Self::TransactionNotFound { transaction_id } => {
                write!(f, "transaction not found in durable log: {transaction_id}")
            }
            Self::AlreadyDecided { decision } => {
                write!(
                    f,
                    "decision {decision:?} already recorded; replay it via recover instead"
                )
            }
            Self::NotPrepared { state } => {
                write!(
                    f,
                    "commit requires all participants prepared, current state {state:?}"
                )
            }
            Self::MixedCommitForbidden(diagnostics) => {
                write!(f, "mixed/contradictory evidence forbids commit probing; ")?;
                write!(
                    f,
                    "state {:?}, pending {:?}; verify read-only or adjudicate",
                    diagnostics.state, diagnostics.pending_participants
                )
            }
            Self::ParticipantNotConnected { name } => {
                write!(f, "participant not connected for recovery replay: {name}")
            }
            Self::InvalidAdjudication { reason } => {
                write!(f, "invalid adjudication: {reason}")
            }
        }
    }
}

impl std::error::Error for CoordinatorError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Log(error) => Some(error),
            _ => None,
        }
    }
}

impl From<LogStoreError> for CoordinatorError {
    fn from(error: LogStoreError) -> Self {
        Self::Log(error)
    }
}
