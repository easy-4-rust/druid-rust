//! 协调日志存储抽象。
//!
//! 设计上下文（design.md D6）：先定义存储抽象及模型，不以进程内内存状态
//! 代替 durable log；SQLite 是参考实现，文件 append-only 可作为后续适配器。
//! Rust 扩展：对应规格 durable-two-phase-commit「决策与参与者结果必须持久化」。

use super::log_store_error::LogStoreError;
use super::sequenced_event::SequencedEvent;
use super::two_phase_event::TwoPhaseEvent;
use super::two_phase_log::TwoPhaseLog;

/// 协调日志存储合同。
///
/// 键形如 `2pc:tx:{id}`；事件按单调序列号追加，任何一批追加要么整体生效
/// 要么整体被拒（协议不变量由折算校验）。实现必须支持崩溃后重开同一存储
/// 读取完整历史。
pub trait TwoPhaseLogStore {
    /// 原子追加一批事件：折算校验失败时整批被拒，存储不留任何行。
    ///
    /// 参数 `transaction_id`：事务标识；`events`：按协议顺序排列的事件批次。
    fn append(&self, transaction_id: &str, events: &[TwoPhaseEvent]) -> Result<(), LogStoreError>;

    /// 读取并折算指定事务的完整历史；事务不存在时返回 `None`。
    fn load(&self, transaction_id: &str) -> Result<Option<TwoPhaseLog>, LogStoreError>;

    /// 读取指定事务的原始事件序列（含单调序列号），用于诊断与顺序验证。
    fn load_events(&self, transaction_id: &str) -> Result<Vec<SequencedEvent>, LogStoreError>;

    /// 列出存储中的全部事务标识（恢复扫描入口），按日志键排序。
    fn transaction_ids(&self) -> Result<Vec<String>, LogStoreError>;
}
