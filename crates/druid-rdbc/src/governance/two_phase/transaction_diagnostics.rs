//! 只读核验返回的可诊断事务快照。
//!
//! Rust 扩展：对应规格 durable-two-phase-commit「Mixed 状态禁止以再次提交
//! 探测」中"返回可诊断的未决状态和所需核验步骤"。

use super::global_decision::GlobalDecision;
use super::participant_record::ParticipantRecord;
use super::participant_state::ParticipantState;
use super::recovery_action::RecoveryAction;
use super::recovery_plan::plan_recovery;
use super::transaction_state::TransactionState;
use super::two_phase_log::TwoPhaseLog;

/// 事务的可诊断快照：状态、决策、逐参与者证据与所需核验步骤。
///
/// 由日志只读推导，构造过程不产生任何外部副作用。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransactionDiagnostics {
    /// 事务标识。
    pub transaction_id: String,
    /// 持久化键 `2pc:tx:{id}`。
    pub log_key: String,
    /// 协调器事务状态。
    pub state: TransactionState,
    /// 已落盘的全局决策。
    pub decision: GlobalDecision,
    /// 逐参与者的分支状态证据。
    pub participants: Vec<ParticipantRecord>,
    /// 未决参与者名单（unknown / mixed，或已 prepare 但决策未落盘）。
    pub pending_participants: Vec<String>,
    /// 所需的只读核验步骤（人可读）。
    pub verification_steps: Vec<String>,
    /// 是否已达全局终态（committed/aborted）。
    pub terminal: bool,
    /// 是否允许按已落盘决策做 commit 幂等重放（≠ commit 探测）。
    pub commit_retry_allowed: bool,
    /// 恢复规划器对当前日志给出的动作。
    pub recovery_action: RecoveryAction,
}

impl TransactionDiagnostics {
    /// 从协调日志只读推导诊断快照。
    #[must_use]
    pub fn from_log(log: &TwoPhaseLog) -> Self {
        let recovery_action = plan_recovery(log);
        let mut pending_participants = Vec::new();
        let mut verification_steps = Vec::new();
        for record in &log.participants {
            match record.state {
                ParticipantState::Mixed => {
                    pending_participants.push(record.name.clone());
                    verification_steps.push(format!(
                        "participant {} shows contradictory evidence: read-only verify the actual branch outcome; commit/rollback probing is forbidden",
                        record.name
                    ));
                }
                ParticipantState::Unknown => {
                    pending_participants.push(record.name.clone());
                    verification_steps.push(format!(
                        "participant {} outcome is unconfirmed (network failure): read-only verify branch state; unknown must not be treated as uncommitted",
                        record.name
                    ));
                }
                ParticipantState::Prepared if log.decision == GlobalDecision::Undecided => {
                    pending_participants.push(record.name.clone());
                }
                _ => {}
            }
        }
        if log.state == TransactionState::Prepared && log.decision == GlobalDecision::Undecided {
            verification_steps.push(
                "transaction is in-doubt: no durable decision exists; resolve via approved manual/policy adjudication; commit probing is forbidden".to_string(),
            );
        }
        if log.state == TransactionState::Mixed
            || log
                .participants
                .iter()
                .any(|record| record.state == ParticipantState::Mixed)
        {
            verification_steps.push(
                "mixed state: only read-only verification, replay of the recorded decision, or approved adjudication is allowed".to_string(),
            );
        }
        Self {
            transaction_id: log.transaction_id.clone(),
            log_key: log.log_key(),
            state: log.state,
            decision: log.decision,
            participants: log.participants.clone(),
            pending_participants,
            verification_steps,
            terminal: matches!(
                log.state,
                TransactionState::Committed | TransactionState::Aborted
            ),
            commit_retry_allowed: recovery_action.allows_commit_retry(),
            recovery_action,
        }
    }
}
