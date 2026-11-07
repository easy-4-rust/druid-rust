//! 参与者外部操作合同。
//!
//! 实现方封装真实资源（XA 分支、外部服务等）的分支操作。合同要点：
//! - 每个方法都可能被恢复流程多次调用，实现方应尽量幂等；
//! - 结果无法确认时必须返回 [`ParticipantError::Network`]（协调器记为
//!   unknown），绝不允许把"没收到确认"上报为成功；
//! - 参与者观察到与协调器已落盘决策矛盾的事实时返回
//!   [`ParticipantError::Contradicted`]（协调器记为 Mixed）。
//!
//! Rust 扩展：对应规格 durable-two-phase-commit「部分参与者结果保持显式可区分」。

use super::participant_error::ParticipantError;
use super::prepare_vote::PrepareVote;

/// 事务参与者：一个可 prepare/commit/rollback 的资源分支。
pub trait TwoPhaseParticipant {
    /// 参与者资源名；与协调日志 `Begin` 中的名字一一对应。
    fn name(&self) -> &str;

    /// 发起 prepare 询问，返回投票结果。
    ///
    /// `Ok(PrepareVote::Yes)`：分支已推进到提交点；`Ok(PrepareVote::No)` 或
    /// `Err(Refused)`：拒绝 prepare（参与者将自行回滚分支）；`Err(Network)`：
    /// 投票无法确认。
    fn prepare(&mut self) -> Result<PrepareVote, ParticipantError>;

    /// 按已落盘 commit 决策提交分支。
    ///
    /// 只允许在决策已持久化后调用（含恢复重放）；`Err(Refused)` 表示参与
    /// 者否认存在已 prepare 的分支，与决策矛盾，协调器记为 Mixed。
    fn commit(&mut self) -> Result<(), ParticipantError>;

    /// 按已落盘 rollback 决策回滚分支。
    ///
    /// `Err(Refused)` 表示分支不存在或已回滚，效果等同 aborted；
    /// `Err(Contradicted)` 表示参与者报告分支已提交，协调器记为 Mixed。
    fn rollback(&mut self) -> Result<(), ParticipantError>;
}
