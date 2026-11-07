//! 一轮恢复的结果。
//!
//! Rust 扩展：对应规格 durable-two-phase-commit「重放必须幂等且不重复副作用」
//! 与「部分参与者结果保持显式可区分」的恢复出口。

use super::external_effect::ExternalEffect;
use super::recovery_action::RecoveryAction;
use super::two_phase_log::TwoPhaseLog;

/// `recover` 的返回：规划动作、重放后的最新日志与本轮实际外部效果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryOutcome {
    /// 恢复规划器给出的动作（决定本轮允许做什么）。
    pub action: RecoveryAction,
    /// 本轮重放完成后的最新协调日志快照。
    pub log: TwoPhaseLog,
    /// 本轮实际发出的外部命令（已完成的外部效果绝不重复出现）。
    pub external_effects: Vec<ExternalEffect>,
}
