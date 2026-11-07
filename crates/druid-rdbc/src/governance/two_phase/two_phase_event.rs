//! 协调日志的 append-only 事件。
//!
//! 持久化存储按事件顺序（序列号）追加；恢复时按序折算回 [`TwoPhaseLog`]
//! 快照。事件模型保证"决策顺序不可重排"：决策只能追加一次，任何试图重排
//! 或回退决策的历史都会在折算阶段被拒绝。
//!
//! Rust 扩展：对应规格 durable-two-phase-commit「决策与参与者结果必须持久化」
//! 要求保存的事务、参与者、准备投票、决策与完成结果。

use serde::{Deserialize, Serialize};

use super::global_decision::GlobalDecision;
use super::participant_state::ParticipantState;
use super::prepare_vote::PrepareVote;

/// 协调日志中的一条 append-only 事件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TwoPhaseEvent {
    /// 事务创建：在任何外部副作用之前落盘全部参与者名单。
    Begin {
        /// 参与者资源名列表（顺序即协议顺序）。
        participants: Vec<String>,
    },
    /// 单个参与者的 prepare 投票（每张投票独立落盘，崩溃后保留部分证据）。
    PrepareVote {
        /// 参与者资源名。
        participant: String,
        /// 投票结果。
        vote: PrepareVote,
    },
    /// 全局决策落盘；必须在发送任何 commit/rollback 之前写入。
    Decision {
        /// 全局决策。
        decision: GlobalDecision,
    },
    /// 单个参与者的外部操作结果（提交/回滚确认、网络 unknown 或矛盾 Mixed）。
    Outcome {
        /// 参与者资源名。
        participant: String,
        /// 观察到的分支状态。
        state: ParticipantState,
    },
    /// 人工或已批准策略的裁决结果（只读核验后录入，不是 commit 探测）。
    Adjudication {
        /// 参与者资源名。
        participant: String,
        /// 裁决确认的分支状态。
        state: ParticipantState,
    },
}
