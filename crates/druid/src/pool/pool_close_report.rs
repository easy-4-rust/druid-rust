//! Druid Pool 关闭流程的结构化结果。

/// 一次 Pool 关闭调用完成后的生命周期快照。
///
/// `shutdown_complete` 表示池的受监管生命周期任务、创建任务、活动租约和关闭
/// worker 均已排空，且没有遗留隔离 Holder 或异常退出的 worker；它**不等于**所有物理驱动关闭都成功。
/// 驱动关闭超时会通过 `close_timeout_total` 暴露，当前没有覆盖所有关闭路径的统一 close-failure 计数。
///
/// `pending_creators` 包括正在调用 Factory 的创建任务，以及已经把物理连接关闭
/// 责任移交给 CloseWorker、仍持有创建注册的清理任务。
///
/// `pending_close_commands` 只统计有界队列中的命令，不包含 worker 当前正在处理的
/// 命令；后者由 `close_worker_busy` 单独表示。若 worker 在命令执行期间异常退出，
/// busy 会保持 true，表示该命令的物理关闭结果未决，而不是 worker 仍在运行。
///
/// 这是关闭调用返回时的点时快照，而不是跨多个原子计数器的事务性快照。仍在归还的
/// 活动租约或关闭 worker 可以继续推进状态；需要确认后续进展时再次调用
/// `close_with_report` 获取新快照。
#[must_use = "PoolCloseReport contains shutdown completion and outstanding cleanup state"]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PoolCloseReport {
    /// 关闭流程的所有受监管工作是否已经排空。
    pub shutdown_complete: bool,
    /// 本次关闭是否有任一受监管阶段超过配置的 shutdown deadline。
    ///
    /// 活动连接仍由调用方持有时，`shutdown_complete` 可以为 false，而此字段为 false。
    pub timed_out: bool,
    /// 当前 Pool 是否已经进入 closed 状态；从未初始化的 Pool 按 Java 语义关闭无副作用。
    pub pool_closed: bool,
    /// 尚未结束的 Factory 创建任务及其转移出的创建清理责任数。
    pub pending_creators: usize,
    /// 已通知丢弃、但逻辑租约尚未完成所有权交接的连接数。
    pub pending_owner_transfers: usize,
    /// 物理关闭中断后仍被隔离持有的 Holder 数量，不能视为已清理。
    pub pending_owner_discards: usize,
    /// 因物理关闭 Future 中断而由 Pool 保留的 Holder 数量；Pool drop 时释放。
    pub quarantined_close_owners: usize,
    /// 仍由应用持有的活动逻辑连接数。
    pub active_connections: usize,
    /// 当前池内空闲物理连接数。
    pub idle_connections: usize,
    /// 当前池计数中的物理连接数；正在异步关闭的 Holder 可能已先从该计数扣除。
    pub total_connections: usize,
    /// 有界关闭队列中尚未被 worker 接收的命令数。
    pub pending_close_commands: usize,
    /// CloseWorker 当前正在处理命令；若它在命令执行期间异常退出，该值保持 true 表示结果未决。
    pub close_worker_busy: bool,
    /// CloseWorker task panicked or otherwise terminated abnormally; sticky for this Pool generation.
    pub close_worker_failed: bool,
    /// CloseWorker 是否按正常 drain 流程退出；异常退出不会设置为 true，从未初始化时按无需 worker 处理。
    pub close_worker_terminated: bool,
    /// Filter 销毁链是否已完整执行返回（单个 Filter 的错误仍由链内部记录），或本次生命周期从未初始化 Filter。
    pub filters_destroyed: bool,
    /// Pool 生命周期内有界关闭队列拒绝命令的累计次数。
    pub close_queue_rejected_total: u64,
    /// Pool 生命周期内已记录的物理关闭超时累计次数。
    pub close_timeout_total: u64,
}
