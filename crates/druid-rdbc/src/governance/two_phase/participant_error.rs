//! 参与者外部操作失败类型。
//!
//! Rust 扩展：对应规格 durable-two-phase-commit「部分参与者结果保持显式可
//! 区分」——网络失败必须与明确拒绝、矛盾证据可区分。

use std::fmt;

/// 参与者操作失败。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParticipantError {
    /// 参与者明确拒绝该操作（语义随操作而定：prepare 投 No、rollback 分支
    /// 不存在等，见 [`super::participant::TwoPhaseParticipant`] 各方法说明）。
    Refused(String),
    /// 网络或超时导致结果无法确认；协调器必须记为 unknown，不得视为未提交。
    Network(String),
    /// 参与者报告与已落盘决策矛盾的结果；协调器必须记为 Mixed。
    Contradicted(String),
}

impl fmt::Display for ParticipantError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(reason) => write!(f, "participant refused: {reason}"),
            Self::Network(reason) => write!(f, "participant result unconfirmed: {reason}"),
            Self::Contradicted(reason) => {
                write!(f, "participant contradicted the decision: {reason}")
            }
        }
    }
}

impl std::error::Error for ParticipantError {}
