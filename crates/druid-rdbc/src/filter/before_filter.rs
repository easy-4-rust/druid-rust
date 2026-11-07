//! Filter 前置（before）合同的内核泛型定义（ADR-CRATE-004 方案 B1）。
//!
//! 对应 Java：`com.alibaba.druid.filter.Filter` 中执行前置、配置装载、事件
//! 通知与生命周期方法族；Rust 侧拆分为 [`BeforeFilter`]/
//! [`super::AfterFilter`]/[`super::ExtendedFilter`]/[`super::ResultSetFilter`]。
//!
//! 本 trait 是 `druid` 侧 `druid::core::filter::BeforeFilter` 的内核化投影，
//! 逐个搬移签名可完全由内核类型表达的成员；方法签名中的
//! `DruidPooledConnection`/`DruidError` 经 [`FilterContext`] 关联类型
//! `C::Connection`/`C::Error` 抽象（不把产品错误 taxonomy 引入内核）。
//! 签名仍引用产品运行时调用链（`*FilterChain`）或产品值类型
//! （`RegisteredLob`、`ConnectionOpenResult` 等）的成员——池生命周期四钩子、
//! 标准链 around 钩子与 Clob 族——留驻 `druid` 侧完整合同，待 B2 以调用链
//! 合同下沉。`druid` 侧通过毯式桥接实现把所有旧 trait 实现者映射到本
//! trait 的 `DruidPooledConnection` 实例，旧路径符号与调用点零改动。

use super::filter_context::FilterContext;
use super::{
    BatchExecContext, ConnectionEvent, ConnectionEventContext, ExecContext, ExecOperation,
    ResultSetEvent, StatementEvent, StatementEventContext, StatementPropertyEvent,
};
use std::collections::HashMap;

/// 执行前置、配置装载、事件通知与生命周期的内核过滤合同。
///
/// 泛型参数 `C` 是过滤器链运行时上下文（见 [`FilterContext`]）；错误经
/// `C::Error` 传播。默认实现语义与 `druid` 侧同名方法逐字对应，保证桥接
/// 后行为不变。
#[async_trait::async_trait]
pub trait BeforeFilter<C: FilterContext>: Send + Sync {
    /// 过滤器名称；对应 Java: Filter 子类的类名标识。
    fn name(&self) -> &str;

    /// 在标准语句属性读取前检查操作；参数为 Java 同名 getter 事件，返回允许读取或 SQL 错误。
    /// 对应 Java: Filter#statement_getMaxRows 等属性读取过滤器入口。
    fn standard_statement_property_read(
        &self,
        _event: &StatementPropertyEvent,
    ) -> Result<(), C::Error> {
        Ok(())
    }

    /// 执行前置入口；返回错误会中止物理执行。
    /// 对应 Java: Filter#statement_prepare/execute 前置族。
    async fn before(&self, context: &mut ExecContext<'_>) -> Result<(), C::Error>;

    /// 预编译 SQL 改写；默认原样放行。
    /// 对应 Java: Filter#statement_prepare。
    fn prepare_statement_sql(&self, sql: &str) -> Result<String, C::Error> {
        Ok(sql.to_owned())
    }

    /// 批次 SQL 改写；默认原样放行。
    /// 对应 Java: Filter#statement_addBatch。
    fn statement_add_batch_sql(&self, sql: &str) -> Result<String, C::Error> {
        Ok(sql.to_owned())
    }

    /// 执行失败后通知；默认放行原错误。
    /// 对应 Java: Filter#statement_executeErrorAfter。
    async fn before_execute_error(
        &self,
        _context: &ExecContext<'_>,
        _error: &C::Error,
    ) -> Result<(), C::Error> {
        Ok(())
    }

    /// 从连接属性装载配置；默认无操作。
    /// 对应 Java: Filter#configFromProperties。
    fn config_from_properties(
        &self,
        _properties: &std::collections::HashMap<String, String>,
    ) -> Result<(), C::Error> {
        Ok(())
    }

    /// 从系统属性装载配置；默认无操作。
    /// 对应 Java: Filter#configFromSystemProperties。
    fn config_from_system_properties(
        &self,
        _properties: &HashMap<String, String>,
    ) -> Result<(), C::Error> {
        Ok(())
    }

    /// 批次执行前置；默认降级为单条 [`Self::before`]，保持既有过滤器兼容。
    /// 对应 Java: Filter#statement_executeBatch 前置。
    async fn before_batch(&self, context: &mut BatchExecContext<'_>) -> Result<(), C::Error> {
        let params = context
            .parameter_sets
            .last()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut execute_context = ExecContext {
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
            fingerprint: context.fingerprint,
            in_transaction: context.in_transaction,
            operation: ExecOperation::Batch,
        };
        self.before(&mut execute_context).await
    }

    /// 批次执行失败后通知；默认降级为单条 [`Self::before_execute_error`]。
    /// 对应 Java: Filter#statement_executeBatchErrorAfter。
    async fn before_batch_error(
        &self,
        context: &BatchExecContext<'_>,
        error: &C::Error,
    ) -> Result<(), C::Error> {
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
            fingerprint: context.fingerprint,
            in_transaction: context.in_transaction,
            operation: ExecOperation::Batch,
        };
        self.before_execute_error(&execute_context, error).await
    }

    /// 连接事件通知；默认无操作。
    /// 对应 Java: Filter#connection_connectBefore 等事件族。
    async fn on_connection_event(&self, _event: &ConnectionEvent) -> Result<(), C::Error> {
        Ok(())
    }

    /// 连接事件上下文通知；默认委托 [`Self::on_connection_event`]。
    async fn on_connection_event_context(
        &self,
        context: &ConnectionEventContext<'_>,
    ) -> Result<(), C::Error> {
        self.on_connection_event(context.event).await
    }

    /// 标准 metadata 获取前置通知；默认无操作。
    /// 对应 Java: Filter#connection_getMetaData 前置。
    async fn standard_connection_get_meta_data_before(
        &self,
        _connection_id: u64,
    ) -> Result<(), C::Error> {
        Ok(())
    }

    /// 标准 metadata 获取后置通知；默认无操作。
    /// 对应 Java: Filter#connection_getMetaData 后置。
    async fn standard_connection_get_meta_data_after(
        &self,
        _connection_id: u64,
        _result: &Result<(), C::Error>,
    ) -> Result<(), C::Error> {
        Ok(())
    }

    /// 语句事件通知；默认无操作。
    /// 对应 Java: Filter#statementCreateAfter 等事件族。
    async fn on_statement_event(&self, _event: &StatementEvent) -> Result<(), C::Error> {
        Ok(())
    }

    /// 语句事件上下文通知；默认委托 [`Self::on_statement_event`]。
    async fn on_statement_event_context(
        &self,
        context: &StatementEventContext<'_>,
    ) -> Result<(), C::Error> {
        self.on_statement_event(context.event).await
    }

    /// 语句关闭上下文通知；默认无操作。
    /// 对应 Java: Filter#statement_close 后置。
    fn on_statement_close_context(
        &self,
        _context: &StatementEventContext<'_>,
    ) -> Result<(), C::Error> {
        Ok(())
    }

    /// 结果集事件通知；默认无操作。
    /// 对应 Java: Filter#resultSet_open 后置事件族。
    async fn on_result_set_event(&self, _event: &ResultSetEvent) -> Result<(), C::Error> {
        Ok(())
    }

    /// 过滤器初始化；默认无操作。
    /// 对应 Java: Filter#init。
    async fn init(&self) -> Result<(), C::Error> {
        Ok(())
    }

    /// 过滤器销毁；默认无操作。
    /// 对应 Java: Filter#destroy。
    async fn destroy(&self) -> Result<(), C::Error> {
        Ok(())
    }
}
