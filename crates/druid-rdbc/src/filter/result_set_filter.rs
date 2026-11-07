//! ResultSet 周围（around/observe）合同的内核泛型定义（ADR-CRATE-004 方案 B1）。
//!
//! 对应 Java：`com.alibaba.druid.filter.Filter` 的 `resultSet_*` 方法族；
//! Rust 侧拆分为 [`ResultSetFilter`] 及同模块的
//! [`super::BeforeFilter`]/[`super::AfterFilter`]/[`super::ExtendedFilter`]。
//!
//! 本 trait 是 `druid` 侧 `druid::core::result_set_filter::ResultSetFilter`
//! 的内核化投影：上下文与操作描述符值对象
//! （[`ResultSetFilterContext`]/[`ResultSetRowOperation`]/
//! [`ResultSetPropertyOperation`]/[`ResultSetPropertyValue`]/
//! [`ResultSetObjectRead`]）随 B1 一并下沉内核；签名中的 `DruidError` 经
//! [`FilterContext`] 关联类型 `C::Error` 抽象。签名仍引用产品运行时结果集
//! 调用链（`StandardResultSetFilterChain`）与代理打开上下文
//! （`StandardResultSetOpenContext`）的成员——`standard_result_set_next/
//! close/value/meta_data/was_null/update` around 钩子与
//! `standard_result_set_open_after_with_proxy`——留驻 `druid` 侧完整合同，
//! 待 B2 以调用链合同下沉。

use super::filter_context::FilterContext;
use super::{
    ResultSetFilterContext, ResultSetObjectRead, ResultSetPropertyOperation,
    ResultSetPropertyValue, ResultSetRowOperation,
};
use crate::error::SqlWarning;
use crate::metadata::ResultSetMetaData;
use crate::resource::{RdbcInputStream, RdbcReader};
use crate::result_set::{ColumnIndex, ResultSetNavigation, ResultSetRead, ResultSetStreamKind};
use crate::statement::Statement;
use crate::types::{RdbcObject, Value};
use std::sync::Arc;

/// 标准结果集表面的周围（around）与前后观察内核过滤合同。
///
/// 默认实现语义与 `druid` 侧同名方法逐字对应：观察钩子默认放行，around
/// 钩子默认经惰性 `next` 闭包继续调用链。
#[async_trait::async_trait]
pub trait ResultSetFilter<C: FilterContext>: Send + Sync {
    /// 包围结果集警告读取；参数为上下文和惰性后续调用，返回可改写的完整警告链。
    /// 对应 Java: Filter#resultSet_getWarnings。
    fn standard_result_set_get_warnings(
        &self,
        _context: &ResultSetFilterContext,
        next: &mut dyn FnMut() -> Result<Option<SqlWarning>, C::Error>,
    ) -> Result<Option<SqlWarning>, C::Error> {
        next()
    }

    /// 包围结果集警告清除；参数为上下文和惰性后续调用，返回原操作结果。
    /// 对应 Java: Filter#resultSet_clearWarnings。
    fn standard_result_set_clear_warnings(
        &self,
        _context: &ResultSetFilterContext,
        next: &mut dyn FnMut() -> Result<(), C::Error>,
    ) -> Result<(), C::Error> {
        next()
    }

    /// 包围原行操作；参数为上下文、独立操作身份与惰性后续调用，返回原结果。
    /// 默认继续下一Filter。对应 Java: Filter#resultSet_insertRow/updateRow/deleteRow/refreshRow/cancelRowUpdates/moveToInsertRow/moveToCurrentRow。
    fn standard_result_set_row_operation(
        &self,
        _context: &ResultSetFilterContext,
        _operation: ResultSetRowOperation,
        next: &mut dyn FnMut() -> Result<(), C::Error>,
    ) -> Result<(), C::Error> {
        next()
    }

    /// 包围资源对象读取；参数为上下文、治理列、原标签、请求及后续调用。
    /// 返回完整资源句柄或 SQL NULL，不扁平化、不消费流。对应 Java: Filter#resultSet_getRef/getBlob/getClob/getArray/getURL/getRowId/getNClob/getSQLXML。
    fn standard_result_set_resource(
        &self,
        _context: &ResultSetFilterContext,
        _column: Option<ColumnIndex>,
        _label: Option<&str>,
        _request: &ResultSetRead,
        next: &mut dyn FnMut() -> Result<RdbcObject, C::Error>,
    ) -> Result<RdbcObject, C::Error> {
        next()
    }

    /// 包围字节流读取；参数保留下标/标签和流类型，返回同一可空流或错误。
    /// 默认惰性委托，不预读资源。对应 Java: Filter#resultSet_getAsciiStream/getUnicodeStream/getBinaryStream。
    fn standard_result_set_input_stream(
        &self,
        _context: &ResultSetFilterContext,
        _column: Option<ColumnIndex>,
        _label: Option<&str>,
        _kind: ResultSetStreamKind,
        next: &mut dyn FnMut() -> Result<Option<RdbcInputStream>, C::Error>,
    ) -> Result<Option<RdbcInputStream>, C::Error> {
        next()
    }

    /// 包围字符流读取；参数保留下标/标签及国家字符标志，返回同一Reader或错误。
    /// 默认不定位标签或读取游标。对应 Java: Filter#resultSet_getCharacterStream/getNCharacterStream。
    fn standard_result_set_reader(
        &self,
        _context: &ResultSetFilterContext,
        _column: Option<ColumnIndex>,
        _label: Option<&str>,
        _national: bool,
        next: &mut dyn FnMut() -> Result<Option<RdbcReader>, C::Error>,
    ) -> Result<Option<RdbcReader>, C::Error> {
        next()
    }

    /// 包围原导航请求；参数为上下文、完整导航和惰性后续调用，返回原状态或错误。
    /// 对应 Java: Filter 的 ResultSet 导航方法；短路时后续 future 不被轮询。
    async fn standard_result_set_navigation<'a>(
        &'a self,
        _context: &'a ResultSetFilterContext,
        _navigation: ResultSetNavigation,
        next: std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<bool, C::Error>> + Send + 'a>,
        >,
    ) -> Result<bool, C::Error> {
        next.await
    }

    /// 包围原属性调用；参数为上下文、完整描述符及后续调用，返回同类型属性值。
    /// 对应 Java: Filter 的 ResultSet 属性与 findColumn 方法。
    fn standard_result_set_property(
        &self,
        _context: &ResultSetFilterContext,
        _request: ResultSetPropertyOperation<'_>,
        next: &mut dyn FnMut() -> Result<ResultSetPropertyValue, C::Error>,
    ) -> Result<ResultSetPropertyValue, C::Error> {
        next()
    }

    /// 包围完整元数据句柄读取，允许外部实现者短路且不公开私有链或原生所有权。
    /// 参数为上下文和后续调用；返回同一平台句柄或精确错误。
    /// 对应 Java: Filter#resultSet_getMetaData；默认保留既有before/after观察。
    fn standard_result_set_metadata(
        &self,
        context: &ResultSetFilterContext,
        next: &mut dyn FnMut() -> Result<Arc<dyn ResultSetMetaData>, C::Error>,
    ) -> Result<Arc<dyn ResultSetMetaData>, C::Error> {
        self.standard_result_set_meta_data_before(context)?;
        let mut result = next();
        self.standard_result_set_meta_data_after(context, &mut result)?;
        result
    }

    /// 包围逻辑创建语句查询，可默认委托或返回拥有型共享替换句柄。
    /// 参数为上下文与后续调用；返回可空标准语句或精确错误，不公开原生连接。
    /// 对应 Java: Filter#resultSet_getStatement。
    fn standard_result_set_statement(
        &self,
        _context: &ResultSetFilterContext,
        next: &mut dyn FnMut() -> Result<Option<Box<dyn Statement>>, C::Error>,
    ) -> Result<Option<Box<dyn Statement>>, C::Error> {
        next()
    }

    /// 包围六种完整对象读取重载，保留可空映射、目标类型与返回句柄身份。
    /// 参数为上下文、已治理列、原列名、原请求及后续操作；返回完整对象或精确错误。
    /// 对应 Java: Filter#resultSet_getObject(int/String, Map/Class)。
    /// 默认仅委托后续操作，不定位原列名、不消费资源、不公开驱动所有权。
    fn standard_result_set_object(
        &self,
        _context: &ResultSetFilterContext,
        _column: Option<ColumnIndex>,
        _label: Option<&str>,
        _request: &ResultSetObjectRead<'_>,
        next: &mut dyn FnMut() -> Result<RdbcObject, C::Error>,
    ) -> Result<RdbcObject, C::Error> {
        next()
    }

    /// 包围完整标量读取重载，保留原列名、scale 与 Calendar 参数身份。
    /// 参数含上下文、可空已治理列、原列名、读取描述符和后续操作；返回值或原错误。
    /// 对应 Java: Filter#resultSet_getBigDecimal/getDate/getTime/getTimestamp。
    /// 列名未配置治理时允许在驱动定位前短路；默认调用后续操作，不公开驱动所有权。
    fn standard_result_set_read(
        &self,
        _context: &ResultSetFilterContext,
        _column: Option<ColumnIndex>,
        _label: Option<&str>,
        _request: &ResultSetRead,
        next: &mut dyn FnMut() -> Result<Value, C::Error>,
    ) -> Result<Value, C::Error> {
        next()
    }

    /// Observes a successfully registered result set.
    /// 对应 Java: FilterEventAdapter#resultSetOpenAfter 观察点。
    fn result_set_open_after(&self, _context: &ResultSetFilterContext) -> Result<(), C::Error> {
        Ok(())
    }

    /// Runs before `ResultSet::next`.
    fn standard_result_set_next_before(
        &self,
        _context: &ResultSetFilterContext,
    ) -> Result<(), C::Error> {
        Ok(())
    }

    /// Runs after `ResultSet::next`.
    fn standard_result_set_next_after(
        &self,
        _context: &ResultSetFilterContext,
        _result: &Result<bool, C::Error>,
    ) -> Result<(), C::Error> {
        Ok(())
    }

    /// Runs before `ResultSet::close`.
    fn standard_result_set_close_before(
        &self,
        _context: &ResultSetFilterContext,
    ) -> Result<(), C::Error> {
        Ok(())
    }

    /// Runs after `ResultSet::close`.
    fn standard_result_set_close_after(
        &self,
        _context: &ResultSetFilterContext,
        _result: &Result<(), C::Error>,
    ) -> Result<(), C::Error> {
        Ok(())
    }

    /// Runs before `ResultSet::value`.
    fn standard_result_set_value_before(
        &self,
        _context: &ResultSetFilterContext,
        _column: ColumnIndex,
    ) -> Result<(), C::Error> {
        Ok(())
    }

    /// Runs after `ResultSet::value` and may replace the result.
    fn standard_result_set_value_after(
        &self,
        _context: &ResultSetFilterContext,
        _column: ColumnIndex,
        _result: &mut Result<Value, C::Error>,
    ) -> Result<(), C::Error> {
        Ok(())
    }

    /// Runs before `ResultSet::meta_data`.
    fn standard_result_set_meta_data_before(
        &self,
        _context: &ResultSetFilterContext,
    ) -> Result<(), C::Error> {
        Ok(())
    }

    /// Runs after `ResultSet::meta_data` and may replace the result.
    fn standard_result_set_meta_data_after(
        &self,
        _context: &ResultSetFilterContext,
        _result: &mut Result<Arc<dyn ResultSetMetaData>, C::Error>,
    ) -> Result<(), C::Error> {
        Ok(())
    }

    /// Runs before `ResultSet::was_null`.
    fn standard_result_set_was_null_before(
        &self,
        _context: &ResultSetFilterContext,
    ) -> Result<(), C::Error> {
        Ok(())
    }

    /// Runs after `ResultSet::was_null` and may replace the result.
    fn standard_result_set_was_null_after(
        &self,
        _context: &ResultSetFilterContext,
        _result: &mut Result<bool, C::Error>,
    ) -> Result<(), C::Error> {
        Ok(())
    }
}
