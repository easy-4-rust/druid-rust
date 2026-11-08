//! Druid filters over the canonical RDBC standard surface.

use super::{
    ClobFilterChain, ConnectionCloseFilterChain, ConnectionOpenFilterChain, ConnectionOpenResult,
    DataSourceGetConnectionFilterChain, DataSourceReleaseConnectionFilterChain, DruidError,
    DruidPooledConnection, ExecResult, RdbcClob, RdbcInputStream, RdbcOutputStream, RdbcReader,
    RdbcString, RdbcWriter, RegisteredLob, SqlWarning, StandardConnectionLobFilterChain,
    StandardConnectionMetaDataFilterChain, StandardConnectionWarningFilterChain,
    StandardStatementWarningFilterChain,
};
use druid_rdbc::resource::{Blob, Clob, NClob};
use std::sync::Arc;
use std::time::Duration;

pub mod config;
pub mod encoding;
pub mod mysql8datetime;

// ADR-CRATE-003 P3.3b：Filter 链上下文与事件值对象已下沉
// `druid-rdbc::filter`（与运行时类型解耦的前置）。此处保留同名 re-export，
// `druid::core::filter::*` 与 `druid::core::*` 公共路径不变。
pub use druid_rdbc::filter::{
    BatchExecContext, BatchExecKind, ClobEvent, ConnectionEvent, ConnectionEventContext,
    DataSourceEvent, ExecContext, ExecOperation, ResultSetEvent, StatementEvent,
    StatementEventContext, StatementPropertyEvent,
};

// ADR-CRATE-004 方案 B2 议题 1：chain 装配/调用合同（`FilterChainOps`）下沉
// 内核；`FilterChainImpl` 经 `filter_chain_impl/chain_ops.rs` 实现该合同
// （委托既有 inherent 方法，调用点零改动）。此处 re-export 保持产品侧可命名。
pub use druid_rdbc::filter::FilterChainOps;

#[async_trait::async_trait]
pub trait BeforeFilter: Send + Sync {
    fn name(&self) -> &str;

    /// 在标准语句属性读取前检查操作；参数为 Java 同名 getter 事件，返回允许读取或 SQL 错误。
    /// 对应 Java: Filter#statement_getMaxRows 等属性读取过滤器入口。
    fn standard_statement_property_read(
        &self,
        _event: &StatementPropertyEvent,
    ) -> Result<(), DruidError> {
        Ok(())
    }

    /// 包围 Callable OUT NULL 状态读取；参数为标准调用链，返回最终布尔状态或原始错误。
    /// 对应 Java: Filter#callableStatement_wasNull；默认委托以兼容已有过滤器。
    fn standard_callable_was_null(
        &self,
        chain: &mut super::StandardCallableWasNullFilterChain<'_>,
    ) -> Result<bool, DruidError> {
        chain.callable_statement_was_null()
    }

    /// 包围标准语句批次清除；参数为调用链，返回过滤或驱动结果。
    /// 对应 Java: Filter#statement_clearBatch；默认继续调用以保持已有过滤器兼容。
    fn standard_statement_clear_batch(
        &self,
        chain: &mut super::StandardStatementClearBatchFilterChain<'_>,
    ) -> Result<(), DruidError> {
        chain.statement_clear_batch()
    }

    /// 包围标准语句设置或取消；参数为链和操作，返回最终生效参数或原始错误。
    /// 对应 Java: Filter#statement_setXxx/statement_cancel；默认委托保持既有过滤器兼容。
    fn standard_statement_mutation(
        &self,
        chain: &mut super::StandardStatementMutationFilterChain<'_>,
        mutation: super::StatementMutation,
    ) -> Result<super::StatementMutation, DruidError> {
        chain.apply(mutation)
    }

    async fn data_source_get_connection(
        &self,
        chain: &mut DataSourceGetConnectionFilterChain<'_>,
        max_wait: Duration,
    ) -> Result<DruidPooledConnection, DruidError> {
        chain.data_source_get_connection(max_wait).await
    }

    async fn data_source_release_connection(
        &self,
        chain: &mut DataSourceReleaseConnectionFilterChain<'_>,
        connection: &mut DruidPooledConnection,
    ) -> Result<(), DruidError> {
        chain.data_source_recycle(connection).await
    }

    async fn connection_connect(
        &self,
        chain: &mut ConnectionOpenFilterChain<'_>,
        properties: &mut std::collections::HashMap<String, String>,
    ) -> Result<ConnectionOpenResult, DruidError> {
        chain.connection_connect(properties).await
    }

    async fn connection_close(
        &self,
        chain: &mut ConnectionCloseFilterChain<'_>,
    ) -> Result<(), DruidError> {
        chain.connection_close().await
    }

    /// 读取连接警告；参数为标准连接调用链，返回可由过滤器改写的警告。
    /// 对应 Java: Filter#connection_getWarnings。
    async fn connection_get_warnings(
        &self,
        chain: &mut StandardConnectionWarningFilterChain<'_>,
    ) -> Result<Option<SqlWarning>, DruidError> {
        chain.connection_get_warnings().await
    }

    /// 清除连接警告；参数为标准连接调用链，返回过滤或底层操作结果。
    /// 对应 Java: Filter#connection_clearWarnings。
    async fn connection_clear_warnings(
        &self,
        chain: &mut StandardConnectionWarningFilterChain<'_>,
    ) -> Result<(), DruidError> {
        chain.connection_clear_warnings().await
    }

    /// 包围标准语句的警告读取；参数为语句链，返回可改写的完整警告。
    /// 对应 Java: Filter#statement_getWarnings；标准 RDBC 方法是同步的。
    fn standard_statement_get_warnings(
        &self,
        chain: &mut StandardStatementWarningFilterChain<'_>,
    ) -> Result<Option<SqlWarning>, DruidError> {
        chain.statement_get_warnings()
    }

    /// 包围标准语句的警告清除；参数为语句链，返回过滤或驱动结果。
    /// 对应 Java: Filter#statement_clearWarnings；标准 RDBC 方法是同步的。
    fn standard_statement_clear_warnings(
        &self,
        chain: &mut StandardStatementWarningFilterChain<'_>,
    ) -> Result<(), DruidError> {
        chain.statement_clear_warnings()
    }

    /// 创建 Blob；参数为标准连接链，返回已登记的受管资源。
    async fn connection_create_blob(
        &self,
        chain: &mut StandardConnectionLobFilterChain<'_>,
    ) -> Result<RegisteredLob<dyn Blob>, DruidError> {
        chain.connection_create_blob().await
    }

    /// 创建 Clob；参数为标准连接链，返回已登记的受管资源。
    async fn connection_create_clob(
        &self,
        chain: &mut StandardConnectionLobFilterChain<'_>,
    ) -> Result<RegisteredLob<dyn Clob>, DruidError> {
        chain.connection_create_clob().await
    }

    /// 创建 NClob；参数为标准连接链，返回已登记的受管资源。
    async fn connection_create_n_clob(
        &self,
        chain: &mut StandardConnectionLobFilterChain<'_>,
    ) -> Result<RegisteredLob<dyn NClob>, DruidError> {
        chain.connection_create_n_clob().await
    }

    async fn before(&self, context: &mut ExecContext<'_>) -> Result<(), DruidError>;

    fn prepare_statement_sql(&self, sql: &str) -> Result<String, DruidError> {
        Ok(sql.to_owned())
    }

    fn statement_add_batch_sql(&self, sql: &str) -> Result<String, DruidError> {
        Ok(sql.to_owned())
    }

    async fn before_execute_error(
        &self,
        _context: &ExecContext<'_>,
        _error: &DruidError,
    ) -> Result<(), DruidError> {
        Ok(())
    }

    fn config_from_properties(
        &self,
        _properties: &std::collections::HashMap<String, String>,
    ) -> Result<(), DruidError> {
        Ok(())
    }

    fn config_from_system_properties(
        &self,
        _properties: &std::collections::HashMap<String, String>,
    ) -> Result<(), DruidError> {
        Ok(())
    }

    async fn before_batch(&self, context: &mut BatchExecContext<'_>) -> Result<(), DruidError> {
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

    async fn before_batch_error(
        &self,
        context: &BatchExecContext<'_>,
        error: &DruidError,
    ) -> Result<(), DruidError> {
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

    async fn on_connection_event(&self, _event: &ConnectionEvent) -> Result<(), DruidError> {
        Ok(())
    }

    async fn on_connection_event_context(
        &self,
        context: &ConnectionEventContext<'_>,
    ) -> Result<(), DruidError> {
        self.on_connection_event(context.event).await
    }

    async fn standard_connection_get_meta_data_before(
        &self,
        _connection_id: u64,
    ) -> Result<(), DruidError> {
        Ok(())
    }

    async fn standard_connection_get_meta_data_after(
        &self,
        _connection_id: u64,
        _result: &Result<(), DruidError>,
    ) -> Result<(), DruidError> {
        Ok(())
    }

    /// 包围完整标准 metadata 获取；参数为连接链，返回可替换的受管原始对象。
    /// 对应 Java: Filter#connection_getMetaData。默认兼容既有前置/后置通知。
    async fn standard_connection_get_meta_data(
        &self,
        chain: &mut StandardConnectionMetaDataFilterChain<'_>,
    ) -> Result<Box<dyn druid_rdbc::metadata::DatabaseMetaData>, DruidError> {
        let connection_id = chain.connection_id();
        self.standard_connection_get_meta_data_before(connection_id)
            .await?;
        let result = chain.connection_get_meta_data().await;
        let status = result.as_ref().map(|_| ()).map_err(Clone::clone);
        self.standard_connection_get_meta_data_after(connection_id, &status)
            .await?;
        result
    }

    async fn on_statement_event(&self, _event: &StatementEvent) -> Result<(), DruidError> {
        Ok(())
    }

    async fn on_statement_event_context(
        &self,
        context: &StatementEventContext<'_>,
    ) -> Result<(), DruidError> {
        self.on_statement_event(context.event).await
    }

    fn on_statement_close_context(
        &self,
        _context: &StatementEventContext<'_>,
    ) -> Result<(), DruidError> {
        Ok(())
    }

    async fn on_result_set_event(&self, _event: &ResultSetEvent) -> Result<(), DruidError> {
        Ok(())
    }

    async fn clob_length(&self, chain: &mut ClobFilterChain<'_>) -> Result<i64, DruidError> {
        chain.clob_length().await
    }

    async fn clob_get_sub_string(
        &self,
        chain: &mut ClobFilterChain<'_>,
        position: i64,
        length: i32,
    ) -> Result<RdbcString, DruidError> {
        chain.clob_get_sub_string(position, length).await
    }

    async fn clob_get_character_stream(
        &self,
        chain: &mut ClobFilterChain<'_>,
    ) -> Result<RdbcReader, DruidError> {
        chain.clob_get_character_stream().await
    }

    async fn clob_get_ascii_stream(
        &self,
        chain: &mut ClobFilterChain<'_>,
    ) -> Result<RdbcInputStream, DruidError> {
        chain.clob_get_ascii_stream().await
    }

    async fn clob_position_string(
        &self,
        chain: &mut ClobFilterChain<'_>,
        pattern: &RdbcString,
        start: i64,
    ) -> Result<Option<i64>, DruidError> {
        chain.clob_position_string(pattern, start).await
    }

    async fn clob_position_clob(
        &self,
        chain: &mut ClobFilterChain<'_>,
        pattern: &RdbcClob,
        start: i64,
    ) -> Result<Option<i64>, DruidError> {
        chain.clob_position_clob(pattern, start).await
    }

    async fn clob_set_string(
        &self,
        chain: &mut ClobFilterChain<'_>,
        position: i64,
        value: &RdbcString,
    ) -> Result<i32, DruidError> {
        chain.clob_set_string(position, value).await
    }

    async fn clob_set_string_range(
        &self,
        chain: &mut ClobFilterChain<'_>,
        position: i64,
        value: &RdbcString,
        offset: i32,
        length: i32,
    ) -> Result<i32, DruidError> {
        chain
            .clob_set_string_range(position, value, offset, length)
            .await
    }

    async fn clob_set_ascii_stream(
        &self,
        chain: &mut ClobFilterChain<'_>,
        position: i64,
    ) -> Result<RdbcOutputStream, DruidError> {
        chain.clob_set_ascii_stream(position).await
    }

    async fn clob_set_character_stream(
        &self,
        chain: &mut ClobFilterChain<'_>,
        position: i64,
    ) -> Result<RdbcWriter, DruidError> {
        chain.clob_set_character_stream(position).await
    }

    async fn clob_truncate(
        &self,
        chain: &mut ClobFilterChain<'_>,
        length: i64,
    ) -> Result<(), DruidError> {
        chain.clob_truncate(length).await
    }

    async fn clob_free(&self, chain: &mut ClobFilterChain<'_>) -> Result<(), DruidError> {
        chain.clob_free().await
    }

    async fn clob_get_character_stream_range(
        &self,
        chain: &mut ClobFilterChain<'_>,
        position: i64,
        length: i64,
    ) -> Result<RdbcReader, DruidError> {
        chain
            .clob_get_character_stream_range(position, length)
            .await
    }

    async fn init(&self) -> Result<(), DruidError> {
        Ok(())
    }

    async fn destroy(&self) -> Result<(), DruidError> {
        Ok(())
    }
}

#[async_trait::async_trait]
pub trait AfterFilter: Send + Sync {
    fn name(&self) -> &str;

    async fn after(
        &self,
        context: &ExecContext<'_>,
        result: &Result<ExecResult, DruidError>,
        elapsed: Duration,
    ) -> Result<(), DruidError>;

    async fn after_batch(
        &self,
        context: &BatchExecContext<'_>,
        result: &Result<Vec<i32>, DruidError>,
        elapsed: Duration,
    ) -> Result<(), DruidError> {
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

    async fn after_connection_event(
        &self,
        _event: &ConnectionEvent,
        _elapsed: Duration,
    ) -> Result<(), DruidError> {
        Ok(())
    }

    async fn after_connection_event_context(
        &self,
        context: &ConnectionEventContext<'_>,
        elapsed: Duration,
    ) -> Result<(), DruidError> {
        self.after_connection_event(context.event, elapsed).await
    }
}

#[async_trait::async_trait]
pub trait ExtendedFilter: Send + Sync {
    async fn on_statement_property_event(
        &self,
        _event: &StatementPropertyEvent,
    ) -> Result<(), DruidError> {
        Ok(())
    }

    async fn on_clob_event(&self, _event: &ClobEvent) -> Result<(), DruidError> {
        Ok(())
    }

    async fn on_datasource_event(&self, _event: &DataSourceEvent) -> Result<(), DruidError> {
        Ok(())
    }

    async fn config_from_properties(
        &mut self,
        _properties: &std::collections::HashMap<String, String>,
    ) -> Result<(), DruidError> {
        Ok(())
    }

    fn is_wrapper_for(&self, _type_name: &str) -> bool {
        false
    }
}

/// P3.3b：为池化连接实现内核侧泛型上下文。
///
/// 对应 `docs/migration/trait-exception-review-20261023.md` §4 的裁决：
/// Filter trait 下沉 `druid-rdbc` 时以 `FilterContext` 关联类型引用运行时
/// 类型，`druid` 侧提供本实现。关联 `Connection = Self` 使池化连接身份
/// 保持唯一，`Error = DruidError` 保持产品错误 taxonomy 不进入内核。
impl druid_rdbc::filter::FilterContext for DruidPooledConnection {
    type Connection = Self;
    type Error = DruidError;
}

/// ADR-CRATE-004 方案 B1 桥接：把本侧 [`BeforeFilter`] 的 trait 对象映射为
/// 内核 `druid_rdbc::filter::BeforeFilter<DruidPooledConnection>` 实例。
///
/// 对应 Java: com.alibaba.druid.filter.Filter（内核侧投影合同）。稳定版 Rust
/// 有三条编译器边界使 ADR 草案的兼容机制不可用，故以 trait 对象桥接替代：
///
/// 1. trait 别名不稳定：`pub type BeforeFilter = 内核 BeforeFilter<...>` 在
///    impl/dyn trait 位置报 E0404（type aliases cannot be used as traits）；
/// 2. `impl<T> 内核 trait for T where T: 本侧 trait` 报 E0210（未覆盖类型
///    参数出现在首个本地类型之前），无法对具体类型做跨 crate 毯式转发；
/// 3. `impl<'a, T> 内核 trait for &'a T` 同样报 E0210：引用是基本类型构造
///    器，但不改变孤儿规则的覆盖判定。
///
/// trait 对象 `dyn BeforeFilter` 与运行时存储形态 `Arc<dyn BeforeFilter>`
/// 均为无类型参数的本地类型，孤儿规则允许直接实现。调用链/FilterManager
/// 持有的过滤器集合因此可零包装地满足内核合同；签名可由内核类型表达的
/// 方法族逐个转发（`DruidError` 即 `C::Error`），签名仍引用产品运行时调用
/// 链/值类型（`*FilterChain`、`RegisteredLob`、`ConnectionOpenResult` 等）
/// 的成员留驻本侧完整合同，待 B2 以调用链合同下沉后收敛。本侧符号、实现
/// 头与调用点零改动。
#[async_trait::async_trait]
impl druid_rdbc::filter::BeforeFilter<DruidPooledConnection> for dyn BeforeFilter {
    fn name(&self) -> &str {
        <dyn BeforeFilter>::name(self)
    }

    fn standard_statement_property_read(
        &self,
        event: &StatementPropertyEvent,
    ) -> Result<(), DruidError> {
        <dyn BeforeFilter>::standard_statement_property_read(self, event)
    }

    async fn before(&self, context: &mut ExecContext<'_>) -> Result<(), DruidError> {
        <dyn BeforeFilter>::before(self, context).await
    }

    fn prepare_statement_sql(&self, sql: &str) -> Result<String, DruidError> {
        <dyn BeforeFilter>::prepare_statement_sql(self, sql)
    }

    fn statement_add_batch_sql(&self, sql: &str) -> Result<String, DruidError> {
        <dyn BeforeFilter>::statement_add_batch_sql(self, sql)
    }

    async fn before_execute_error(
        &self,
        context: &ExecContext<'_>,
        error: &DruidError,
    ) -> Result<(), DruidError> {
        <dyn BeforeFilter>::before_execute_error(self, context, error).await
    }

    fn config_from_properties(
        &self,
        properties: &std::collections::HashMap<String, String>,
    ) -> Result<(), DruidError> {
        <dyn BeforeFilter>::config_from_properties(self, properties)
    }

    fn config_from_system_properties(
        &self,
        properties: &std::collections::HashMap<String, String>,
    ) -> Result<(), DruidError> {
        <dyn BeforeFilter>::config_from_system_properties(self, properties)
    }

    async fn before_batch(&self, context: &mut BatchExecContext<'_>) -> Result<(), DruidError> {
        <dyn BeforeFilter>::before_batch(self, context).await
    }

    async fn before_batch_error(
        &self,
        context: &BatchExecContext<'_>,
        error: &DruidError,
    ) -> Result<(), DruidError> {
        <dyn BeforeFilter>::before_batch_error(self, context, error).await
    }

    async fn on_connection_event(&self, event: &ConnectionEvent) -> Result<(), DruidError> {
        <dyn BeforeFilter>::on_connection_event(self, event).await
    }

    async fn on_connection_event_context(
        &self,
        context: &ConnectionEventContext<'_>,
    ) -> Result<(), DruidError> {
        <dyn BeforeFilter>::on_connection_event_context(self, context).await
    }

    async fn standard_connection_get_meta_data_before(
        &self,
        connection_id: u64,
    ) -> Result<(), DruidError> {
        <dyn BeforeFilter>::standard_connection_get_meta_data_before(self, connection_id).await
    }

    async fn standard_connection_get_meta_data_after(
        &self,
        connection_id: u64,
        result: &Result<(), DruidError>,
    ) -> Result<(), DruidError> {
        <dyn BeforeFilter>::standard_connection_get_meta_data_after(self, connection_id, result)
            .await
    }

    async fn on_statement_event(&self, event: &StatementEvent) -> Result<(), DruidError> {
        <dyn BeforeFilter>::on_statement_event(self, event).await
    }

    async fn on_statement_event_context(
        &self,
        context: &StatementEventContext<'_>,
    ) -> Result<(), DruidError> {
        <dyn BeforeFilter>::on_statement_event_context(self, context).await
    }

    fn on_statement_close_context(
        &self,
        context: &StatementEventContext<'_>,
    ) -> Result<(), DruidError> {
        <dyn BeforeFilter>::on_statement_close_context(self, context)
    }

    async fn on_result_set_event(&self, event: &ResultSetEvent) -> Result<(), DruidError> {
        <dyn BeforeFilter>::on_result_set_event(self, event).await
    }

    async fn init(&self) -> Result<(), DruidError> {
        <dyn BeforeFilter>::init(self).await
    }

    async fn destroy(&self) -> Result<(), DruidError> {
        <dyn BeforeFilter>::destroy(self).await
    }
}

/// ADR-CRATE-004 方案 B1 桥接（存储形态）：`Arc<dyn BeforeFilter>` 直接实现
/// 内核 `BeforeFilter<DruidPooledConnection>`。
///
/// 调用链/FilterManager 的过滤器存储形态即 `Arc<dyn BeforeFilter>`；转发
/// 委托 `dyn` 桥接，经 dyn 分发抵达各实现者的覆写。
#[async_trait::async_trait]
impl druid_rdbc::filter::BeforeFilter<DruidPooledConnection> for Arc<dyn BeforeFilter> {
    fn name(&self) -> &str {
        <dyn BeforeFilter>::name(&**self)
    }

    fn standard_statement_property_read(
        &self,
        event: &StatementPropertyEvent,
    ) -> Result<(), DruidError> {
        <dyn BeforeFilter>::standard_statement_property_read(&**self, event)
    }

    async fn before(&self, context: &mut ExecContext<'_>) -> Result<(), DruidError> {
        <dyn BeforeFilter>::before(&**self, context).await
    }

    fn prepare_statement_sql(&self, sql: &str) -> Result<String, DruidError> {
        <dyn BeforeFilter>::prepare_statement_sql(&**self, sql)
    }

    fn statement_add_batch_sql(&self, sql: &str) -> Result<String, DruidError> {
        <dyn BeforeFilter>::statement_add_batch_sql(&**self, sql)
    }

    async fn before_execute_error(
        &self,
        context: &ExecContext<'_>,
        error: &DruidError,
    ) -> Result<(), DruidError> {
        <dyn BeforeFilter>::before_execute_error(&**self, context, error).await
    }

    fn config_from_properties(
        &self,
        properties: &std::collections::HashMap<String, String>,
    ) -> Result<(), DruidError> {
        <dyn BeforeFilter>::config_from_properties(&**self, properties)
    }

    fn config_from_system_properties(
        &self,
        properties: &std::collections::HashMap<String, String>,
    ) -> Result<(), DruidError> {
        <dyn BeforeFilter>::config_from_system_properties(&**self, properties)
    }

    async fn before_batch(&self, context: &mut BatchExecContext<'_>) -> Result<(), DruidError> {
        <dyn BeforeFilter>::before_batch(&**self, context).await
    }

    async fn before_batch_error(
        &self,
        context: &BatchExecContext<'_>,
        error: &DruidError,
    ) -> Result<(), DruidError> {
        <dyn BeforeFilter>::before_batch_error(&**self, context, error).await
    }

    async fn on_connection_event(&self, event: &ConnectionEvent) -> Result<(), DruidError> {
        <dyn BeforeFilter>::on_connection_event(&**self, event).await
    }

    async fn on_connection_event_context(
        &self,
        context: &ConnectionEventContext<'_>,
    ) -> Result<(), DruidError> {
        <dyn BeforeFilter>::on_connection_event_context(&**self, context).await
    }

    async fn standard_connection_get_meta_data_before(
        &self,
        connection_id: u64,
    ) -> Result<(), DruidError> {
        <dyn BeforeFilter>::standard_connection_get_meta_data_before(&**self, connection_id).await
    }

    async fn standard_connection_get_meta_data_after(
        &self,
        connection_id: u64,
        result: &Result<(), DruidError>,
    ) -> Result<(), DruidError> {
        <dyn BeforeFilter>::standard_connection_get_meta_data_after(&**self, connection_id, result)
            .await
    }

    async fn on_statement_event(&self, event: &StatementEvent) -> Result<(), DruidError> {
        <dyn BeforeFilter>::on_statement_event(&**self, event).await
    }

    async fn on_statement_event_context(
        &self,
        context: &StatementEventContext<'_>,
    ) -> Result<(), DruidError> {
        <dyn BeforeFilter>::on_statement_event_context(&**self, context).await
    }

    fn on_statement_close_context(
        &self,
        context: &StatementEventContext<'_>,
    ) -> Result<(), DruidError> {
        <dyn BeforeFilter>::on_statement_close_context(&**self, context)
    }

    async fn on_result_set_event(&self, event: &ResultSetEvent) -> Result<(), DruidError> {
        <dyn BeforeFilter>::on_result_set_event(&**self, event).await
    }

    async fn init(&self) -> Result<(), DruidError> {
        <dyn BeforeFilter>::init(&**self).await
    }

    async fn destroy(&self) -> Result<(), DruidError> {
        <dyn BeforeFilter>::destroy(&**self).await
    }
}

/// ADR-CRATE-004 方案 B1 桥接：把本侧 [`AfterFilter`] 的 trait 对象映射为
/// 内核 `druid_rdbc::filter::AfterFilter<DruidPooledConnection>` 实例。
///
/// 四个成员签名均可由内核类型表达，完整转发；边界与 [`BeforeFilter`]
/// 桥接相同（E0404/E0210），`after_batch` 内核默认需 `C::Error: Clone`，
/// `DruidError` 满足。
#[async_trait::async_trait]
impl druid_rdbc::filter::AfterFilter<DruidPooledConnection> for dyn AfterFilter {
    fn name(&self) -> &str {
        <dyn AfterFilter>::name(self)
    }

    async fn after(
        &self,
        context: &ExecContext<'_>,
        result: &Result<ExecResult, DruidError>,
        elapsed: Duration,
    ) -> Result<(), DruidError> {
        <dyn AfterFilter>::after(self, context, result, elapsed).await
    }

    async fn after_batch(
        &self,
        context: &BatchExecContext<'_>,
        result: &Result<Vec<i32>, DruidError>,
        elapsed: Duration,
    ) -> Result<(), DruidError> {
        <dyn AfterFilter>::after_batch(self, context, result, elapsed).await
    }

    async fn after_connection_event(
        &self,
        event: &ConnectionEvent,
        elapsed: Duration,
    ) -> Result<(), DruidError> {
        <dyn AfterFilter>::after_connection_event(self, event, elapsed).await
    }

    async fn after_connection_event_context(
        &self,
        context: &ConnectionEventContext<'_>,
        elapsed: Duration,
    ) -> Result<(), DruidError> {
        <dyn AfterFilter>::after_connection_event_context(self, context, elapsed).await
    }
}

/// ADR-CRATE-004 方案 B1 桥接（存储形态）：`Arc<dyn AfterFilter>` 直接实现
/// 内核 `AfterFilter<DruidPooledConnection>`。
#[async_trait::async_trait]
impl druid_rdbc::filter::AfterFilter<DruidPooledConnection> for Arc<dyn AfterFilter> {
    fn name(&self) -> &str {
        <dyn AfterFilter>::name(&**self)
    }

    async fn after(
        &self,
        context: &ExecContext<'_>,
        result: &Result<ExecResult, DruidError>,
        elapsed: Duration,
    ) -> Result<(), DruidError> {
        <dyn AfterFilter>::after(&**self, context, result, elapsed).await
    }

    async fn after_batch(
        &self,
        context: &BatchExecContext<'_>,
        result: &Result<Vec<i32>, DruidError>,
        elapsed: Duration,
    ) -> Result<(), DruidError> {
        <dyn AfterFilter>::after_batch(&**self, context, result, elapsed).await
    }

    async fn after_connection_event(
        &self,
        event: &ConnectionEvent,
        elapsed: Duration,
    ) -> Result<(), DruidError> {
        <dyn AfterFilter>::after_connection_event(&**self, event, elapsed).await
    }

    async fn after_connection_event_context(
        &self,
        context: &ConnectionEventContext<'_>,
        elapsed: Duration,
    ) -> Result<(), DruidError> {
        <dyn AfterFilter>::after_connection_event_context(&**self, context, elapsed).await
    }
}

/// ADR-CRATE-004 方案 B1 桥接：把本侧 [`ExtendedFilter`] 的 trait 对象映射
/// 为内核 `druid_rdbc::filter::ExtendedFilter<DruidPooledConnection>` 实例。
///
/// 五个成员签名均可由内核类型表达，完整转发；边界与 [`BeforeFilter`]
/// 桥接相同（E0404/E0210）。
#[async_trait::async_trait]
impl druid_rdbc::filter::ExtendedFilter<DruidPooledConnection> for dyn ExtendedFilter {
    async fn on_statement_property_event(
        &self,
        event: &StatementPropertyEvent,
    ) -> Result<(), DruidError> {
        <dyn ExtendedFilter>::on_statement_property_event(self, event).await
    }

    async fn on_clob_event(&self, event: &ClobEvent) -> Result<(), DruidError> {
        <dyn ExtendedFilter>::on_clob_event(self, event).await
    }

    async fn on_datasource_event(&self, event: &DataSourceEvent) -> Result<(), DruidError> {
        <dyn ExtendedFilter>::on_datasource_event(self, event).await
    }

    async fn config_from_properties(
        &mut self,
        properties: &std::collections::HashMap<String, String>,
    ) -> Result<(), DruidError> {
        <dyn ExtendedFilter>::config_from_properties(self, properties).await
    }

    fn is_wrapper_for(&self, type_name: &str) -> bool {
        <dyn ExtendedFilter>::is_wrapper_for(self, type_name)
    }
}

/// ADR-CRATE-004 方案 B1 桥接（存储形态）：`Arc<dyn ExtendedFilter>` 直接
/// 实现内核 `ExtendedFilter<DruidPooledConnection>`。
#[async_trait::async_trait]
impl druid_rdbc::filter::ExtendedFilter<DruidPooledConnection> for Arc<dyn ExtendedFilter> {
    async fn on_statement_property_event(
        &self,
        event: &StatementPropertyEvent,
    ) -> Result<(), DruidError> {
        <dyn ExtendedFilter>::on_statement_property_event(&**self, event).await
    }

    async fn on_clob_event(&self, event: &ClobEvent) -> Result<(), DruidError> {
        <dyn ExtendedFilter>::on_clob_event(&**self, event).await
    }

    async fn on_datasource_event(&self, event: &DataSourceEvent) -> Result<(), DruidError> {
        <dyn ExtendedFilter>::on_datasource_event(&**self, event).await
    }

    async fn config_from_properties(
        &mut self,
        properties: &std::collections::HashMap<String, String>,
    ) -> Result<(), DruidError> {
        // Arc 无 DerefMut：可变配置装载要求独占访问，经 Arc::get_mut 取得
        // 内部过滤器的可变借用；共享中的 Arc 不允许装载（新增失败路径仅
        // 存在于内核桥接面，不改变任何既有产品路径的行为）。
        match std::sync::Arc::get_mut(self) {
            Some(inner) => <dyn ExtendedFilter>::config_from_properties(inner, properties).await,
            None => Err(DruidError::InvalidArgument(
                "cannot configure a shared Arc<dyn ExtendedFilter>".to_owned(),
            )),
        }
    }

    fn is_wrapper_for(&self, type_name: &str) -> bool {
        <dyn ExtendedFilter>::is_wrapper_for(&**self, type_name)
    }
}
