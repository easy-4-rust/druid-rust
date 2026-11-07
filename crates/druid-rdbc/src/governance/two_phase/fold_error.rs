//! 日志折算（事件历史 → 快照）失败的原因。
//!
//! 折算在写入与读取时都会执行：写入前校验"既有历史 + 新事件"，读取时校验
//! 完整历史。结构损坏的日志永远无法静默通过。
//! Rust 扩展：对应规格 durable-two-phase-commit 中决策顺序与协议不变量。

use super::participant_state::ParticipantState;
use std::fmt;

/// 折算事件历史时发现的协议/结构违规。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FoldError {
    /// 首条事件必须是 Begin。
    MissingBegin,
    /// 重复 Begin。
    DuplicateBegin,
    /// Begin 未声明任何参与者。
    EmptyParticipants,
    /// 事件引用了未在 Begin 声明的参与者。
    UnknownParticipant {
        /// 违规引用的参与者名。
        name: String,
    },
    /// 决策落盘后仍出现 prepare 投票（投票只属于 prepare 阶段）。
    VoteAfterDecision,
    /// 决策落盘前出现完成结果（矛盾证据 Mixed 除外）。
    OutcomeWithoutDecision,
    /// 决策重复落盘：决策只能追加一次，不可重排或回退。
    DuplicateDecision,
    /// 决策事件携带 Undecided（无意义）。
    InvalidDecision,
    /// commit 决策落盘时存在未完成 prepare 投票的参与者。
    CommitWithoutPrepare,
    /// 已确认状态（committed/aborted）被改写。
    ConfirmedStateConflict {
        /// 被改写的参与者名。
        name: String,
    },
    /// 完成结果出现了非终态/非 unknown/非矛盾的非法状态。
    InvalidOutcomeState {
        /// 参与者名。
        name: String,
        /// 非法目标状态。
        state: ParticipantState,
    },
    /// 裁决结论必须是收敛状态（committed/aborted/mixed）。
    InvalidAdjudicationState {
        /// 参与者名。
        name: String,
        /// 非法目标状态。
        state: ParticipantState,
    },
    /// 全局终态之后仍试图追加事件。
    AfterTerminal,
    /// 完成结果与已落盘决策矛盾（如回滚决策下记录"已提交"）。
    OutcomeContradictsDecision {
        /// 参与者名。
        name: String,
    },
}

impl fmt::Display for FoldError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingBegin => write!(f, "first event must be Begin"),
            Self::DuplicateBegin => write!(f, "duplicate Begin event"),
            Self::EmptyParticipants => write!(f, "Begin event declares no participants"),
            Self::UnknownParticipant { name } => {
                write!(f, "event references unknown participant: {name}")
            }
            Self::VoteAfterDecision => write!(f, "prepare vote recorded after decision"),
            Self::OutcomeWithoutDecision => {
                write!(f, "outcome recorded before any decision")
            }
            Self::DuplicateDecision => write!(
                f,
                "decision already recorded; it cannot be reordered or retreated"
            ),
            Self::InvalidDecision => write!(f, "decision event carries Undecided"),
            Self::CommitWithoutPrepare => {
                write!(f, "commit decision without all participants prepared")
            }
            Self::ConfirmedStateConflict { name } => {
                write!(
                    f,
                    "confirmed participant state cannot be overwritten: {name}"
                )
            }
            Self::InvalidOutcomeState { name, state } => {
                write!(f, "invalid outcome state for {name}: {state:?}")
            }
            Self::InvalidAdjudicationState { name, state } => {
                write!(f, "invalid adjudication state for {name}: {state:?}")
            }
            Self::AfterTerminal => write!(f, "event appended after terminal state"),
            Self::OutcomeContradictsDecision { name } => {
                write!(f, "outcome contradicts the recorded decision: {name}")
            }
        }
    }
}

impl std::error::Error for FoldError {}
