//! 带序列号的日志事件。
//!
//! 序列号由存储层在同一写事务内单调分配（`max(seq)+1`），配合
//! `(log_key, seq)` 主键保证事件物理顺序即协议顺序、重启后绝不复用。
//! Rust 扩展：对应规格 durable-two-phase-commit 中"决策顺序不可重排"。

use super::two_phase_event::TwoPhaseEvent;

/// 存储层返回的一条带序列号的日志事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequencedEvent {
    /// 单调递增序列号，从事务首条事件的 1 开始。
    pub seq: u64,
    /// 日志事件本体。
    pub event: TwoPhaseEvent,
}
