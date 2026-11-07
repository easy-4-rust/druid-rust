//! Durable 2PC 协调器：持久化边界、恢复重放与 Mixed 治理（8.3–8.5）。
//!
//! 持久化边界（对应规格「决策与参与者结果必须持久化」）：
//! 1. `begin`：任何外部副作用前落盘事务与全部参与者；
//! 2. `prepare`：每张投票在联系下一个参与者之前单独落盘；
//! 3. `commit`/`rollback`：决策先于任何外部副作用落盘（不可逆点）；
//! 4. `recover`：按 8.1 冻结的 [`plan_recovery`] 决策顺序执行——只重放未完成
//!    分支的既有决策，跳过已完成外部效果（幂等键），Mixed/无决策绝不探测；
//! 5. `verify`：纯只读核验，返回可诊断状态与核验步骤；
//! 6. `adjudicate`：只读核验后的已批准裁决落盘路径。
//!
//! Rust 扩展（无 Java 对应）：Java Druid 只有 XA 分支操作；XA `recover`
//! 不等于本模块的持久化协调器。

use super::coordinator_error::CoordinatorError;
use super::external_effect::ExternalEffect;
use super::global_decision::GlobalDecision;
use super::log_store::TwoPhaseLogStore;
use super::participant::TwoPhaseParticipant;
use super::participant_error::ParticipantError;
use super::participant_state::ParticipantState;
use super::recovery_action::RecoveryAction;
use super::recovery_outcome::RecoveryOutcome;
use super::recovery_plan::plan_recovery;
use super::transaction_diagnostics::TransactionDiagnostics;
use super::transaction_state::TransactionState;
use super::two_phase_event::TwoPhaseEvent;
use super::two_phase_log::TwoPhaseLog;

/// 一个事务作用域内的持久化协调器。
///
/// 每个实例持有一组已连接的参与者（相当于一个协调进程）；崩溃恢复时以
/// 新实例重开同一 [`TwoPhaseLogStore`] 即可重建全部状态。
pub struct DurableTwoPhaseCoordinator<S: TwoPhaseLogStore> {
    /// 持久化协调日志存储。
    store: S,
    /// 当前连接的参与者集合。
    participants: Vec<Box<dyn TwoPhaseParticipant>>,
}

impl<S: TwoPhaseLogStore> DurableTwoPhaseCoordinator<S> {
    /// 以日志存储与已连接的参与者集合构建协调器。
    pub fn new(store: S, participants: Vec<Box<dyn TwoPhaseParticipant>>) -> Self {
        Self {
            store,
            participants,
        }
    }

    /// 在任何外部副作用之前落盘事务与全部参与者名单。
    ///
    /// 返回创建后的协调日志快照；重复 `begin` 会被日志协议拒绝。
    pub fn begin(&mut self, transaction_id: &str) -> Result<TwoPhaseLog, CoordinatorError> {
        let participants: Vec<String> = self
            .participants
            .iter()
            .map(|participant| participant.name().to_string())
            .collect();
        self.store
            .append(transaction_id, &[TwoPhaseEvent::Begin { participants }])?;
        self.load_required(transaction_id)
    }

    /// prepare 阶段：逐参与者询问投票，每张投票先落盘再联系下一个参与者。
    ///
    /// 已确认/已收敛的参与者（prepared/aborted/mixed）跳过，unknown 允许重询。
    /// 全部 Yes 后日志自动收敛为 Prepared；此时决策仍未落盘。
    pub fn prepare(&mut self, transaction_id: &str) -> Result<TwoPhaseLog, CoordinatorError> {
        let log = self.load_required(transaction_id)?;
        // Mixed 证据存在时不再向参与者发起任何探测。
        self.reject_mixed_probe(&log)?;
        if log.decision != GlobalDecision::Undecided {
            return Err(CoordinatorError::AlreadyDecided {
                decision: log.decision,
            });
        }
        self.ensure_connected(&log)?;
        for record in log.participants.clone() {
            // 幂等：已收敛的投票不再打扰；unknown 允许重询。
            if matches!(
                record.state,
                ParticipantState::Prepared
                    | ParticipantState::Aborted
                    | ParticipantState::Committed
            ) {
                continue;
            }
            let event = match self.participant_mut(&record.name)?.prepare() {
                Ok(vote) => TwoPhaseEvent::PrepareVote {
                    participant: record.name.clone(),
                    vote,
                },
                Err(ParticipantError::Refused(_)) => TwoPhaseEvent::PrepareVote {
                    participant: record.name.clone(),
                    vote: super::prepare_vote::PrepareVote::No,
                },
                Err(ParticipantError::Network(_)) => TwoPhaseEvent::PrepareVote {
                    participant: record.name.clone(),
                    vote: super::prepare_vote::PrepareVote::Unknown,
                },
                // prepare 阶段即出现矛盾证据：Mixed 只能落盘待核验。
                Err(ParticipantError::Contradicted(_)) => TwoPhaseEvent::Outcome {
                    participant: record.name.clone(),
                    state: ParticipantState::Mixed,
                },
            };
            // 持久化边界：每张投票独立落盘，崩溃后保留部分证据。
            self.store.append(transaction_id, &[event])?;
        }
        self.load_required(transaction_id)
    }

    /// 提交阶段：commit 决策先落盘（不可逆点），再逐参与者发送 commit。
    ///
    /// 前置条件：决策未落盘、无 Mixed 证据、全部参与者已投票 Yes。
    pub fn commit(&mut self, transaction_id: &str) -> Result<TwoPhaseLog, CoordinatorError> {
        let log = self.load_required(transaction_id)?;
        // Mixed 检查先于决策检查：Mixed 状态下再次 commit 必须返回可诊断
        // 的未决状态（规格「Mixed 状态禁止以再次提交探测」），而不是笼统的
        // "决策已存在"。
        self.reject_mixed_probe(&log)?;
        if log.decision != GlobalDecision::Undecided {
            return Err(CoordinatorError::AlreadyDecided {
                decision: log.decision,
            });
        }
        if !log
            .participants
            .iter()
            .all(|record| record.state == ParticipantState::Prepared)
        {
            return Err(CoordinatorError::NotPrepared { state: log.state });
        }
        self.ensure_connected(&log)?;
        // 持久化边界（不可逆点）：commit 决策必须先于任何 commit 副作用落盘。
        self.store.append(
            transaction_id,
            &[TwoPhaseEvent::Decision {
                decision: GlobalDecision::Commit,
            }],
        )?;
        self.apply_commit(transaction_id, &log)
    }

    /// 回滚阶段：rollback 决策先落盘，再对未回滚参与者发送 rollback。
    ///
    /// 前置条件：commit 决策未落盘（已落盘则只能走 `recover` 重放）。
    pub fn rollback(&mut self, transaction_id: &str) -> Result<TwoPhaseLog, CoordinatorError> {
        let log = self.load_required(transaction_id)?;
        // Mixed 检查先于决策检查：矛盾证据下 rollback 探测同样被拒绝。
        self.reject_mixed_probe(&log)?;
        if log.decision != GlobalDecision::Undecided {
            return Err(CoordinatorError::AlreadyDecided {
                decision: log.decision,
            });
        }
        self.ensure_connected(&log)?;
        // 持久化边界：rollback 决策先于任何 rollback 副作用落盘。
        self.store.append(
            transaction_id,
            &[TwoPhaseEvent::Decision {
                decision: GlobalDecision::Rollback,
            }],
        )?;
        for record in log.participants.clone() {
            // 幂等键：已确认 aborted 的分支不再打扰（含投 No 的参与者）。
            if record.state == ParticipantState::Aborted {
                continue;
            }
            let state = match self.participant_mut(&record.name)?.rollback() {
                Ok(()) => ParticipantState::Aborted,
                // 分支不存在/已回滚：效果等同 aborted。
                Err(ParticipantError::Refused(_)) => ParticipantState::Aborted,
                Err(ParticipantError::Network(_)) => ParticipantState::Unknown,
                // 参与者报告分支已提交：与 rollback 决策矛盾，记 Mixed。
                Err(ParticipantError::Contradicted(_)) => ParticipantState::Mixed,
            };
            self.store.append(
                transaction_id,
                &[TwoPhaseEvent::Outcome {
                    participant: record.name.clone(),
                    state,
                }],
            )?;
        }
        self.load_required(transaction_id)
    }

    /// 恢复重放：按 8.1 冻结的决策顺序处理日志。
    ///
    /// - `Complete` / `Wait` / `VerifyOnly` / `ManualAdjudication`：零外部效果；
    /// - `ReplayCommit` / `ReplayRollback`：只重放未完成分支的既有决策，
    ///   已完成的外部效果（committed/aborted 分支）被幂等跳过。
    pub fn recover(&mut self, transaction_id: &str) -> Result<RecoveryOutcome, CoordinatorError> {
        let log = self.load_required(transaction_id)?;
        let action = plan_recovery(&log);
        let mut external_effects = Vec::new();
        match action {
            RecoveryAction::ReplayCommit => {
                for record in log.participants.clone() {
                    // 幂等键：已完成的外部效果至多一次，绝不重复提交。
                    if record.state == ParticipantState::Committed {
                        continue;
                    }
                    let state = match self.participant_mut(&record.name)?.commit() {
                        Ok(()) => ParticipantState::Committed,
                        Err(ParticipantError::Network(_)) => ParticipantState::Unknown,
                        Err(ParticipantError::Refused(_))
                        | Err(ParticipantError::Contradicted(_)) => ParticipantState::Mixed,
                    };
                    external_effects.push(ExternalEffect::Commit(record.name.clone()));
                    self.store.append(
                        transaction_id,
                        &[TwoPhaseEvent::Outcome {
                            participant: record.name.clone(),
                            state,
                        }],
                    )?;
                }
            }
            RecoveryAction::ReplayRollback => {
                for record in log.participants.clone() {
                    // 幂等键：已确认 aborted 的分支不再重复回滚。
                    if record.state == ParticipantState::Aborted {
                        continue;
                    }
                    let state = match self.participant_mut(&record.name)?.rollback() {
                        Ok(()) => ParticipantState::Aborted,
                        Err(ParticipantError::Refused(_)) => ParticipantState::Aborted,
                        Err(ParticipantError::Network(_)) => ParticipantState::Unknown,
                        Err(ParticipantError::Contradicted(_)) => ParticipantState::Mixed,
                    };
                    external_effects.push(ExternalEffect::Rollback(record.name.clone()));
                    self.store.append(
                        transaction_id,
                        &[TwoPhaseEvent::Outcome {
                            participant: record.name.clone(),
                            state,
                        }],
                    )?;
                }
            }
            // 终态、未决、只读核验与人工裁决路径：零外部效果。
            RecoveryAction::Complete
            | RecoveryAction::Wait
            | RecoveryAction::VerifyOnly
            | RecoveryAction::ManualAdjudication => {}
        }
        let log = self.load_required(transaction_id)?;
        Ok(RecoveryOutcome {
            action,
            log,
            external_effects,
        })
    }

    /// 只读核验：返回可诊断的未决状态与所需核验步骤。
    ///
    /// 不写日志、不联系参与者；Mixed/unknown 的核验入口。
    pub fn verify(&self, transaction_id: &str) -> Result<TransactionDiagnostics, CoordinatorError> {
        let log = self.load_required(transaction_id)?;
        Ok(TransactionDiagnostics::from_log(&log))
    }

    /// 已批准的人工/策略裁决：把只读核验确认的实际结果落盘。
    ///
    /// 约束（对应规格「Mixed 状态禁止以再次提交探测」）：
    /// - 目标必须是收敛结论（committed/aborted/mixed）；
    /// - 已确认状态（committed/aborted）不可覆盖；
    /// - 调用方必须先完成只读核验并取得批准；本方法绝不发送外部命令。
    pub fn adjudicate(
        &mut self,
        transaction_id: &str,
        outcomes: &[(&str, ParticipantState)],
    ) -> Result<TwoPhaseLog, CoordinatorError> {
        let log = self.load_required(transaction_id)?;
        let mut events = Vec::new();
        for (name, target) in outcomes {
            let record = log
                .participants
                .iter()
                .find(|record| &record.name == name)
                .ok_or_else(|| CoordinatorError::InvalidAdjudication {
                    reason: format!(
                        "participant {name} is not part of transaction {transaction_id}"
                    ),
                })?;
            if !matches!(
                target,
                ParticipantState::Committed | ParticipantState::Aborted | ParticipantState::Mixed
            ) {
                return Err(CoordinatorError::InvalidAdjudication {
                    reason: format!(
                        "adjudication for {name} must settle to committed/aborted/mixed, got {target:?}"
                    ),
                });
            }
            if matches!(
                record.state,
                ParticipantState::Committed | ParticipantState::Aborted
            ) {
                return Err(CoordinatorError::InvalidAdjudication {
                    reason: format!(
                        "participant {name} already confirmed as {:?}; adjudication cannot overwrite evidence",
                        record.state
                    ),
                });
            }
            // 幂等：相同结论重复裁决不追加事件。
            if record.state == *target {
                continue;
            }
            events.push(TwoPhaseEvent::Adjudication {
                participant: (*name).to_string(),
                state: *target,
            });
        }
        // 同批裁决原子落盘。
        self.store.append(transaction_id, &events)?;
        self.load_required(transaction_id)
    }

    /// 决策落盘后对全部参与者执行 commit 并逐个落盘结果。
    fn apply_commit(
        &mut self,
        transaction_id: &str,
        log: &TwoPhaseLog,
    ) -> Result<TwoPhaseLog, CoordinatorError> {
        for record in log.participants.clone() {
            let state = match self.participant_mut(&record.name)?.commit() {
                Ok(()) => ParticipantState::Committed,
                Err(ParticipantError::Network(_)) => ParticipantState::Unknown,
                // 提交阶段拒绝/矛盾 = 与已落盘 commit 决策冲突，记 Mixed。
                Err(ParticipantError::Refused(_)) | Err(ParticipantError::Contradicted(_)) => {
                    ParticipantState::Mixed
                }
            };
            self.store.append(
                transaction_id,
                &[TwoPhaseEvent::Outcome {
                    participant: record.name.clone(),
                    state,
                }],
            )?;
        }
        self.load_required(transaction_id)
    }

    /// Mixed 证据存在时拒绝 commit/rollback 探测，返回可诊断状态。
    fn reject_mixed_probe(&self, log: &TwoPhaseLog) -> Result<(), CoordinatorError> {
        if log.state == TransactionState::Mixed
            || log
                .participants
                .iter()
                .any(|record| record.state == ParticipantState::Mixed)
        {
            return Err(CoordinatorError::MixedCommitForbidden(Box::new(
                TransactionDiagnostics::from_log(log),
            )));
        }
        Ok(())
    }

    /// 读取事务日志；不存在时返回 [`CoordinatorError::TransactionNotFound`]。
    fn load_required(&self, transaction_id: &str) -> Result<TwoPhaseLog, CoordinatorError> {
        self.store
            .load(transaction_id)?
            .ok_or_else(|| CoordinatorError::TransactionNotFound {
                transaction_id: transaction_id.to_string(),
            })
    }

    /// 日志中的每个参与者都必须有已连接的实现，缺一即报错。
    fn ensure_connected(&self, log: &TwoPhaseLog) -> Result<(), CoordinatorError> {
        for record in &log.participants {
            let connected = self
                .participants
                .iter()
                .any(|participant| participant.name() == record.name);
            if !connected {
                return Err(CoordinatorError::ParticipantNotConnected {
                    name: record.name.clone(),
                });
            }
        }
        Ok(())
    }

    /// 按名定位可变参与者。
    fn participant_mut(
        &mut self,
        name: &str,
    ) -> Result<&mut Box<dyn TwoPhaseParticipant>, CoordinatorError> {
        self.participants
            .iter_mut()
            .find(|participant| participant.name() == name)
            .ok_or_else(|| CoordinatorError::ParticipantNotConnected {
                name: name.to_string(),
            })
    }
}
