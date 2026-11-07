//! Filter 后置（after）合同的内核泛型定义（ADR-CRATE-004 方案 B1）。
//!
//! 对应 Java：`com.alibaba.druid.filter.Filter` 中执行后置、批次后置与连接
//! 事件后置方法族；Rust 侧拆分为 [`AfterFilter`] 及同模块的
//! [`super::BeforeFilter`]/[`super::ExtendedFilter`]/[`super::ResultSetFilter`]。
//!
//! 本 trait 是 `druid` 侧 `druid::core::filter::AfterFilter` 的内核化投影：
//! 签名中的 `DruidError` 经 [`FilterContext`] 关联类型 `C::Error` 抽象。
//! 全部四个成员签名均可由内核类型表达，故完整搬移；`druid` 侧通过毯式
//! 桥接实现把所有旧 trait 实现者映射到 `DruidPooledConnection` 实例。

use super::filter_context::FilterContext;
use super::{
    BatchExecContext, ConnectionEvent, ConnectionEventContext, ExecContext, ExecOperation,
};
use crate::statement::ExecResult;
use std::time::Duration;

/// 执行后置、批次后置与连接事件后置的内核过滤合同。
///
/// 泛型参数 `C` 是过滤器链运行时上下文；错误经 `C::Error` 传播。
/// [`Self::after_batch`] 的默认实现需要克隆原始错误以合成单条执行上下文
/// （与 `druid` 侧语义逐字对应），故该方法带 `C::Error: Clone` 上界。
#[async_trait::async_trait]
pub trait AfterFilter<C: FilterContext>: Send + Sync {
    /// 过滤器名称；对应 Java: Filter 子类的类名标识。
    fn name(&self) -> &str;

    /// 执行后置入口；参数保留结果（含原始错误）与耗时。
    /// 对应 Java: Filter#statement_executeAfter 等。
    async fn after(
        &self,
        context: &ExecContext<'_>,
        result: &Result<ExecResult, C::Error>,
        elapsed: Duration,
    ) -> Result<(), C::Error>;

    /// 批次执行后置；默认把批次结果合成为单条执行结果后委托 [`Self::after`]，
    /// 保持既有过滤器兼容。对应 Java: Filter#statement_executeBatchAfter。
    async fn after_batch(
        &self,
        context: &BatchExecContext<'_>,
        result: &Result<Vec<i32>, C::Error>,
        elapsed: Duration,
    ) -> Result<(), C::Error>
    where
        C::Error: Clone,
    {
        let execute_result = match result {
            Ok(update_counts) => Ok(ExecResult {
                rows_affected: update_counts
                    .iter()
                    .filter_map(|count| u64::try_from(*count).ok())
                    .sum(),
                last_insert_id: None,
                row_count: None,
            }),
            Err(error) => Err(error.clone()),
        };
        let params = context
            .parameter_sets
            .last()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let execute_context = ExecContext {
            connection_id: context.connection_id,
            statement_id: context.statement_id,
            sql: context.sql.to_owned(),
            params,
            prepared_parameters: context
                .prepared_parameter_sets
                .and_then(|sets| sets.last())
                .map(Vec::as_slice),
            data_source: context.data_source,
            start: context.start,
            fingerprint: None,
            in_transaction: context.in_transaction,
            operation: ExecOperation::Batch,
        };
        self.after(&execute_context, &execute_result, elapsed).await
    }

    /// 连接事件后置通知；默认无操作。
    /// 对应 Java: Filter#connection_connectAfter 等。
    async fn after_connection_event(
        &self,
        _event: &ConnectionEvent,
        _elapsed: Duration,
    ) -> Result<(), C::Error> {
        Ok(())
    }

    /// 连接事件上下文后置通知；默认委托 [`Self::after_connection_event`]。
    async fn after_connection_event_context(
        &self,
        context: &ConnectionEventContext<'_>,
        elapsed: Duration,
    ) -> Result<(), C::Error> {
        self.after_connection_event(context.event, elapsed).await
    }
}
