//! 日志折算：按序把事件历史重建为 [`TwoPhaseLog`] 快照。
//!
//! 决策顺序固定为：Begin 先行、投票只属于 prepare 阶段、决策恰好一次、
//! commit 决策要求全部参与者已投票 Yes、完成结果只出现在决策之后
//! （矛盾证据 Mixed 除外）。折算同时负责从事件流推导全局状态：
//! 全部 committed → Committed，全部 aborted → Aborted，
//! 出现矛盾证据 → Mixed，其余保持 Committing/Aborting。
//! Rust 扩展：对应规格 durable-two-phase-commit「重放必须幂等且不重复副作用」
//! 中"恢复读取日志 → 重建事务和参与者状态"。

use super::fold_error::FoldError;
use super::global_decision::GlobalDecision;
use super::participant_record::ParticipantRecord;
use super::participant_state::ParticipantState;
use super::prepare_vote::PrepareVote;
use super::transaction_state::TransactionState;
use super::two_phase_event::TwoPhaseEvent;
use super::two_phase_log::TwoPhaseLog;

/// 按序列顺序折算事件历史，重建事务与参与者状态快照。
///
/// `transaction_id`：事务标识；`events`：存储层按序列号升序给出的事件。
/// 返回折算后的快照；历史违反协议不变量时返回 [`FoldError`]。
#[must_use = "fold result carries the reconstructed log or an invariant violation"]
pub fn fold_events(
    transaction_id: &str,
    events: &[TwoPhaseEvent],
) -> Result<TwoPhaseLog, FoldError> {
    let mut log = TwoPhaseLog::new(transaction_id, Vec::new());
    let mut begun = false;
    let mut decided = false;
    for event in events {
        match event {
            TwoPhaseEvent::Begin { participants } => {
                if begun {
                    return Err(FoldError::DuplicateBegin);
                }
                if participants.is_empty() {
                    return Err(FoldError::EmptyParticipants);
                }
                log.participants = participants
                    .iter()
                    .map(|name| ParticipantRecord::new(name.clone(), ParticipantState::Unprepared))
                    .collect();
                log.state = TransactionState::Active;
                begun = true;
            }
            TwoPhaseEvent::PrepareVote { participant, vote } => {
                if !begun {
                    return Err(FoldError::MissingBegin);
                }
                // 投票只属于 prepare 阶段：决策落盘后禁止再追加。
                if decided {
                    return Err(FoldError::VoteAfterDecision);
                }
                ensure_not_terminal(&log)?;
                let record = participant_record_mut(&mut log, participant)?;
                let next = match vote {
                    PrepareVote::Yes => ParticipantState::Prepared,
                    // No 投票意味着参与者已自行回滚分支：确认为 aborted。
                    PrepareVote::No => ParticipantState::Aborted,
                    PrepareVote::Unknown => ParticipantState::Unknown,
                };
                ensure_vote_writable(record.state, participant)?;
                record.state = next;
                // 决策前：全部投票 Yes → Prepared，否则处于 Preparing。
                log.state = if log
                    .participants
                    .iter()
                    .all(|record| record.state == ParticipantState::Prepared)
                {
                    TransactionState::Prepared
                } else {
                    TransactionState::Preparing
                };
            }
            TwoPhaseEvent::Decision { decision } => {
                if !begun {
                    return Err(FoldError::MissingBegin);
                }
                // 决策只追加一次：保证决策顺序不可重排、不可回退。
                if decided {
                    return Err(FoldError::DuplicateDecision);
                }
                match decision {
                    GlobalDecision::Undecided => return Err(FoldError::InvalidDecision),
                    GlobalDecision::Commit => {
                        // commit 决策要求全部参与者已投票 Yes，否则视为日志损坏。
                        if !log
                            .participants
                            .iter()
                            .all(|record| record.state == ParticipantState::Prepared)
                        {
                            return Err(FoldError::CommitWithoutPrepare);
                        }
                        log.state = TransactionState::Committing;
                    }
                    GlobalDecision::Rollback => {
                        // 全部参与者已确认回滚（如全部投 No）时直接收敛为终态。
                        log.state = if log
                            .participants
                            .iter()
                            .all(|record| record.state == ParticipantState::Aborted)
                        {
                            TransactionState::Aborted
                        } else {
                            TransactionState::Aborting
                        };
                    }
                }
                log.decision = *decision;
                decided = true;
            }
            TwoPhaseEvent::Outcome { participant, state } => {
                if !begun {
                    return Err(FoldError::MissingBegin);
                }
                // 矛盾证据可在决策前后任何时刻落盘；其余完成结果必须先有决策。
                if *state != ParticipantState::Mixed && !decided {
                    return Err(FoldError::OutcomeWithoutDecision);
                }
                apply_resolution(&mut log, participant, *state, false)?;
            }
            TwoPhaseEvent::Adjudication { participant, state } => {
                if !begun {
                    return Err(FoldError::MissingBegin);
                }
                // 裁决是决策之后的人工收敛动作。
                if !decided {
                    return Err(FoldError::OutcomeWithoutDecision);
                }
                apply_resolution(&mut log, participant, *state, true)?;
            }
        }
    }
    Ok(log)
}

/// 应用一条完成结果或裁决事件，并推导全局状态。
fn apply_resolution(
    log: &mut TwoPhaseLog,
    participant: &str,
    target: ParticipantState,
    is_adjudication: bool,
) -> Result<(), FoldError> {
    ensure_not_terminal(log)?;
    // 目标状态合法性：完成结果允许 committed/aborted/unknown/mixed；
    // 裁决必须给出收敛结论（committed/aborted/mixed）。
    let allowed = match is_adjudication {
        false => matches!(
            target,
            ParticipantState::Committed
                | ParticipantState::Aborted
                | ParticipantState::Unknown
                | ParticipantState::Mixed
        ),
        true => matches!(
            target,
            ParticipantState::Committed | ParticipantState::Aborted | ParticipantState::Mixed
        ),
    };
    if !allowed {
        return match is_adjudication {
            false => Err(FoldError::InvalidOutcomeState {
                name: participant.to_string(),
                state: target,
            }),
            true => Err(FoldError::InvalidAdjudicationState {
                name: participant.to_string(),
                state: target,
            }),
        };
    }
    // 决策值先行复制：避免与下方可变借用重叠。
    let decision = log.decision;
    let record = participant_record_mut(log, participant)?;
    // 已确认状态（committed/aborted）是最终证据，不可改写。
    if matches!(
        record.state,
        ParticipantState::Committed | ParticipantState::Aborted
    ) {
        return Err(FoldError::ConfirmedStateConflict {
            name: participant.to_string(),
        });
    }
    // 与已落盘决策矛盾的结果必须记为 Mixed，而不是相反的确认状态。
    let contradicts = match decision {
        GlobalDecision::Commit => target == ParticipantState::Aborted,
        GlobalDecision::Rollback => target == ParticipantState::Committed,
        GlobalDecision::Undecided => false,
    };
    if contradicts {
        return Err(FoldError::OutcomeContradictsDecision {
            name: participant.to_string(),
        });
    }
    record.state = target;
    // 全局状态推导：矛盾证据优先，其次按全员收敛判定终态；未决证据继续累积。
    if log
        .participants
        .iter()
        .any(|record| record.state == ParticipantState::Mixed)
    {
        log.state = TransactionState::Mixed;
    } else if log
        .participants
        .iter()
        .all(|record| record.state == ParticipantState::Committed)
    {
        log.state = TransactionState::Committed;
    } else if log
        .participants
        .iter()
        .all(|record| record.state == ParticipantState::Aborted)
    {
        log.state = TransactionState::Aborted;
    }
    Ok(())
}

/// 终态之后禁止任何事件。
fn ensure_not_terminal(log: &TwoPhaseLog) -> Result<(), FoldError> {
    if matches!(
        log.state,
        TransactionState::Committed | TransactionState::Aborted
    ) {
        return Err(FoldError::AfterTerminal);
    }
    Ok(())
}

/// 投票只允许发生在未确认分支上（unprepared/prepared/unknown 可继续更新）。
fn ensure_vote_writable(current: ParticipantState, name: &str) -> Result<(), FoldError> {
    if matches!(
        current,
        ParticipantState::Committed | ParticipantState::Aborted | ParticipantState::Mixed
    ) {
        return Err(FoldError::ConfirmedStateConflict {
            name: name.to_string(),
        });
    }
    Ok(())
}

/// 按名定位参与者记录。
fn participant_record_mut<'a>(
    log: &'a mut TwoPhaseLog,
    name: &str,
) -> Result<&'a mut ParticipantRecord, FoldError> {
    log.participants
        .iter_mut()
        .find(|record| record.name == name)
        .ok_or_else(|| FoldError::UnknownParticipant {
            name: name.to_string(),
        })
}
