//! Durable two-phase commit 的协调日志模型与持久化实现。
//!
//! 这是 Rust 侧扩展：Java Druid 只有 XA 资源操作，没有跨资源持久化协调器。
//! 不能把 XA `recover` 当作本模块已持久化。
//!
//! 分层：
//! - 8.1 冻结模型：状态、决策、恢复动作与日志快照（`TransactionState`、
//!   `ParticipantState`、`GlobalDecision`、`RecoveryAction`、`TwoPhaseLog`、
//!   `plan_recovery`）；
//! - 8.2–8.5 durable 实现：append-only 事件与折算（`TwoPhaseEvent`、
//!   `PrepareVote`、`fold_events`）、SQLite 存储适配器（`TwoPhaseLogStore`、
//!   `SqliteTwoPhaseLogStore`，键 `2pc:tx:{id}`、WAL/FULL、序列单调）、
//!   持久化协调器（`DurableTwoPhaseCoordinator`：决策先于副作用的持久化
//!   边界、幂等恢复重放、逐参与者 unknown/Mixed 证据、只读核验与批准裁决）。
//!
//! 对应规格：openspec/changes/migration-completion-roadmap/specs/
//! durable-two-phase-commit/spec.md。

mod coordinator_error;
mod durable_coordinator;
mod external_effect;
mod fold_error;
mod global_decision;
mod log_fold;
mod log_store;
mod log_store_error;
mod participant;
mod participant_error;
mod participant_record;
mod participant_state;
mod prepare_vote;
mod recovery_action;
mod recovery_outcome;
mod recovery_plan;
mod sequenced_event;
mod sqlite_log_store;
mod transaction_diagnostics;
mod transaction_state;
mod two_phase_event;
mod two_phase_log;

pub use coordinator_error::CoordinatorError;
pub use durable_coordinator::DurableTwoPhaseCoordinator;
pub use external_effect::ExternalEffect;
pub use fold_error::FoldError;
pub use global_decision::GlobalDecision;
pub use log_fold::fold_events;
pub use log_store::TwoPhaseLogStore;
pub use log_store_error::LogStoreError;
pub use participant::TwoPhaseParticipant;
pub use participant_error::ParticipantError;
pub use participant_record::ParticipantRecord;
pub use participant_state::ParticipantState;
pub use prepare_vote::PrepareVote;
pub use recovery_action::RecoveryAction;
pub use recovery_outcome::RecoveryOutcome;
pub use recovery_plan::plan_recovery;
pub use sequenced_event::SequencedEvent;
pub use sqlite_log_store::SqliteTwoPhaseLogStore;
pub use transaction_diagnostics::TransactionDiagnostics;
pub use transaction_state::TransactionState;
pub use two_phase_event::TwoPhaseEvent;
pub use two_phase_log::{TwoPhaseLog, TWO_PHASE_LOG_SCHEMA_VERSION};
