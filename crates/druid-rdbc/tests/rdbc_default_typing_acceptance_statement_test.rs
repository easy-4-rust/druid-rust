//! RDBC 默认行为分型验收：Statement / PreparedStatement / CallableStatement 家族。
//!
//! 任务来源：migration-completion-roadmap 4.3「验收 RDBC 默认 `UnsupportedOperation`
//! 与 `0A000` 分型、错误分类、NULL、批处理与资源生命周期；验证默认不支持行为不会被
//! 代理回退成成功」。
//!
//! 本文件对 canonical trait 的每一个默认入口做**精确断言**（错误变体 + operation 名 /
//! SQLState / class / kind / message），并锁定三类默认语义：
//! 1. `UnsupportedOperation`：对应 Java `java.lang.UnsupportedOperationException`，
//!    属于非 JDBC 兼容的默认实现边界（typed option、exec core 等 Rust canonical 新增入口）。
//! 2. `feature_not_supported`（SQLState `0A000`）：对应 Java
//!    `java.sql.SQLFeatureNotSupportedException`，是 JDBC 方法文档规定的标准不支持分型。
//! 3. `AbstractMethodError`（`RdbcError::Other`）：对应 JDK 8 JDBC 4.2 默认方法的
//!    `AbstractMethodError` 语义（executeLargeUpdate/getLargeMaxRows 等）。
//!
//! 同时锁定「默认不支持行为不会被委派代理回退成成功」：显式委派代理逐入口转发时，
//! 错误原样传播（变体与 operation 完全相等），批处理 no-op 默认（clear_*）保持成功。

use druid_rdbc::error::{RdbcError, RdbcErrorKind};
use druid_rdbc::statement::{
    CallableInputParameter, CallableOutParameter, CallableParameter, CallableStatement,
    CurrentResultDisposition, FetchDirection, GeneratedKeys, ParameterIndex,
    PreparedInputParameter, PreparedStatement, Statement,
};
use druid_rdbc::types::RdbcTargetType;
use std::sync::Arc;

// ── 共享精确断言 ─────────────────────────────────────────────────────────────

/// 提取错误值；Ok 类型多为 `Box<dyn ResultSet>` 等无 Debug 的 owned 句柄，
/// 不能使用 `unwrap_err`。
fn err_of<T>(result: Result<T, RdbcError>) -> RdbcError {
    match result {
        Ok(_) => panic!("expected an error, got Ok"),
        Err(error) => error,
    }
}

/// 断言精确的 `UnsupportedOperation`：变体 + operation 名 + 稳定 class/kind。
fn assert_unsupported(error: RdbcError, operation: &str) {
    let RdbcError::UnsupportedOperation { operation: actual } = &error else {
        panic!("expected UnsupportedOperation{{{operation}}}, got {error:?}");
    };
    assert_eq!(*actual, operation, "unexpected operation name");
    assert_eq!(
        error.class_name(),
        "java.lang.UnsupportedOperationException",
        "UnsupportedOperation 必须映射 Java UnsupportedOperationException"
    );
    assert_eq!(error.kind(), RdbcErrorKind::UnsupportedOperation);
}

/// 断言精确的 `0A000` feature-not-supported：SQLState + class + message + kind。
fn assert_feature_not_supported(error: RdbcError, operation: &str) {
    let RdbcError::SqlException(ref exception) = error else {
        panic!("expected SQLFeatureNotSupportedException({operation}), got {error:?}");
    };
    assert_eq!(
        exception.sql_state(),
        Some("0A000"),
        "SQLState 必须是 0A000"
    );
    assert_eq!(
        exception.class_name(),
        "java.sql.SQLFeatureNotSupportedException"
    );
    assert!(exception.is_instance_of("java.sql.SQLNonTransientException"));
    let expected = format!("RDBC operation is not supported: {operation}");
    assert_eq!(
        exception.message(),
        Some(expected.as_str()),
        "message 必须保留 operation 名"
    );
    assert_eq!(error.kind(), RdbcErrorKind::SqlFeatureNotSupported);
}

/// 断言精确的 JDBC 4.2 `AbstractMethodError` 分型（Other 变体 + 完整消息）。
fn assert_abstract_method_error(error: RdbcError, rust_method: &str, java_method: &str) {
    let RdbcError::Other(message) = &error else {
        panic!("expected AbstractMethodError for {rust_method}, got {error:?}");
    };
    let expected =
        format!("AbstractMethodError: druid_rdbc::statement::Statement::{rust_method} is not implemented ({java_method})");
    assert_eq!(
        message, &expected,
        "AbstractMethodError 消息必须精确保留双端方法名"
    );
    assert_eq!(error.class_name(), "rdbc::Other");
}

// ── 最小默认实现（零覆盖，走全部 trait 默认入口） ────────────────────────────

struct DefaultOnlyStatement;
struct DefaultOnlyPreparedStatement;
struct DefaultOnlyCallableStatement;

druid_rdbc::impl_standard_wrapper!(DefaultOnlyStatement => Statement);
druid_rdbc::impl_standard_wrapper!(DefaultOnlyPreparedStatement => PreparedStatement);
druid_rdbc::impl_standard_wrapper!(DefaultOnlyCallableStatement => CallableStatement);

impl Statement for DefaultOnlyStatement {}

// PreparedStatement/CallableStatement 继承 Statement：每个层级都需要显式提供
// 空实现，才能让本层默认入口生效（与 Java 继承链的默认方法解析一致）。
impl Statement for DefaultOnlyPreparedStatement {}
impl PreparedStatement for DefaultOnlyPreparedStatement {}

impl Statement for DefaultOnlyCallableStatement {}
impl PreparedStatement for DefaultOnlyCallableStatement {}
impl CallableStatement for DefaultOnlyCallableStatement {}

// ── Statement：UnsupportedOperation 家族（32 个默认入口逐个精确断言） ────────

#[test]
fn statement_default_entries_report_exact_unsupported_operations() {
    let statement = DefaultOnlyStatement;

    assert_unsupported(
        err_of(statement.get_connection()),
        "statement_get_connection",
    );
    assert_unsupported(statement.options().unwrap_err(), "statement_options");
    // result-set 属性读取在默认 options 不可用时保留独立入口身份，不冒充 options 错误。
    assert_unsupported(
        statement.result_set_type().unwrap_err(),
        "statement_result_set_type",
    );
    assert_unsupported(
        statement.result_set_concurrency().unwrap_err(),
        "statement_result_set_concurrency",
    );
    assert_unsupported(
        statement.result_set_holdability().unwrap_err(),
        "statement_result_set_holdability",
    );
    assert_unsupported(
        statement.max_field_size().unwrap_err(),
        "statement_max_field_size",
    );
    assert_unsupported(statement.max_rows().unwrap_err(), "statement_max_rows");
    assert_unsupported(
        statement.query_timeout().unwrap_err(),
        "statement_query_timeout",
    );
    assert_unsupported(
        statement.fetch_direction().unwrap_err(),
        "statement_fetch_direction",
    );
    assert_unsupported(statement.fetch_size().unwrap_err(), "statement_fetch_size");
    assert_unsupported(statement.batch().unwrap_err(), "statement_batch");
    assert_unsupported(
        statement.get_update_count().unwrap_err(),
        "statement_get_update_count",
    );
    assert_unsupported(
        statement.is_poolable().unwrap_err(),
        "statement_is_poolable",
    );
    assert_unsupported(
        statement.is_close_on_completion().unwrap_err(),
        "statement_is_close_on_completion",
    );
    assert_unsupported(statement.warnings().unwrap_err(), "statement_warnings");
    // warning_messages 走 warnings 默认链，typed 错误原样传播而不是吞成空列表。
    assert_unsupported(
        statement.warning_messages().unwrap_err(),
        "statement_warnings",
    );

    let mut statement = DefaultOnlyStatement;
    assert_unsupported(
        statement.set_max_field_size(1).unwrap_err(),
        "statement_set_max_field_size",
    );
    assert_unsupported(
        statement.set_max_rows(1).unwrap_err(),
        "statement_set_max_rows",
    );
    assert_unsupported(
        statement.set_escape_processing(true).unwrap_err(),
        "statement_set_escape_processing",
    );
    assert_unsupported(
        statement.set_query_timeout(1).unwrap_err(),
        "statement_set_query_timeout",
    );
    assert_unsupported(statement.cancel().unwrap_err(), "statement_cancel");
    assert_unsupported(
        statement.set_cursor_name("cur").unwrap_err(),
        "statement_set_cursor_name",
    );
    assert_unsupported(
        statement
            .set_fetch_direction(FetchDirection::Forward)
            .unwrap_err(),
        "statement_set_fetch_direction",
    );
    assert_unsupported(
        statement.set_fetch_size(1).unwrap_err(),
        "statement_set_fetch_size",
    );
    assert_unsupported(
        statement.add_batch("SELECT 1".to_owned()).unwrap_err(),
        "statement_add_batch",
    );
    assert_unsupported(
        statement.set_poolable(true).unwrap_err(),
        "statement_set_poolable",
    );
    assert_unsupported(
        statement.close_on_completion().unwrap_err(),
        "statement_close_on_completion",
    );
}

#[tokio::test]
async fn statement_async_default_entries_report_exact_unsupported_operations() {
    let mut statement = DefaultOnlyStatement;
    assert_unsupported(
        err_of(statement.execute_query("SELECT 1").await),
        "statement_execute_query",
    );
    assert_unsupported(
        statement
            .execute_update("UPDATE t SET v = 1", GeneratedKeys::None)
            .await
            .unwrap_err(),
        "statement_execute_update",
    );
    assert_unsupported(
        statement
            .execute("SELECT 1", GeneratedKeys::None)
            .await
            .unwrap_err(),
        "statement_execute",
    );
    assert_unsupported(
        statement.execute_batch().await.unwrap_err(),
        "statement_execute_batch",
    );
    assert_unsupported(
        err_of(statement.get_result_set().await),
        "statement_get_result_set",
    );
    assert_unsupported(
        statement
            .get_more_results(CurrentResultDisposition::Default)
            .await
            .unwrap_err(),
        "statement_get_more_results",
    );
    // execute_values 委派 execute_query，typed 错误保留 execute_query 入口身份。
    assert_unsupported(
        err_of(statement.execute_values("SELECT 1", Vec::new()).await),
        "statement_execute_query",
    );
}

#[test]
fn statement_get_more_results_current_validates_disposition_before_delegation() {
    let mut statement = DefaultOnlyStatement;
    // 非法处置常量先返回参数错误，不落入 get_more_results 默认实现。
    let error = futures::executor::block_on(statement.get_more_results_current(0)).unwrap_err();
    let RdbcError::InvalidArgument(message) = &error else {
        panic!("expected InvalidArgument for disposition 0, got {error:?}");
    };
    assert!(
        message.contains("invalid JDBC current result disposition: 0"),
        "unexpected message: {message}"
    );
    // 合法处置进入 get_more_results 默认实现，保留原入口错误。
    let error = futures::executor::block_on(statement.get_more_results_current(1)).unwrap_err();
    assert_unsupported(error, "statement_get_more_results");
}

// ── Statement：0A000 feature-not-supported 家族（5 个默认入口） ─────────────

#[test]
fn statement_feature_default_entries_report_exact_0a000() {
    let statement = DefaultOnlyStatement;
    assert_feature_not_supported(
        err_of(statement.cancellation_control()),
        "statement_cancellation_control",
    );
    assert_feature_not_supported(statement.is_closed().unwrap_err(), "statement_is_closed");

    let mut statement = DefaultOnlyStatement;
    // NULL 游标名三态：None 明确 0A000，不静默当空字符串。
    assert_feature_not_supported(
        statement.set_cursor_name_nullable(None).unwrap_err(),
        "statement_set_cursor_name_nullable",
    );
    // Some 委托既有入口，保留 statement_set_cursor_name 的 UnsupportedOperation。
    assert_unsupported(
        statement.set_cursor_name_nullable(Some("cur")).unwrap_err(),
        "statement_set_cursor_name",
    );
}

#[tokio::test]
async fn statement_feature_async_default_entries_report_exact_0a000() {
    let mut statement = DefaultOnlyStatement;
    assert_feature_not_supported(statement.close().await.unwrap_err(), "statement_close");
    assert_feature_not_supported(
        err_of(statement.generated_keys().await),
        "statement_generated_keys",
    );
    // get_generated_keys 是 generated_keys 的 convenience 名，typed 0A000 原样传播。
    assert_feature_not_supported(
        err_of(statement.get_generated_keys().await),
        "statement_generated_keys",
    );
}

// ── Statement：JDBC 4.2 AbstractMethodError 家族（5 个默认入口） ────────────

#[test]
fn statement_jdbc42_defaults_preserve_abstract_method_error_semantics() {
    let statement = DefaultOnlyStatement;
    assert_abstract_method_error(
        statement.get_large_max_rows().unwrap_err(),
        "get_large_max_rows",
        "java.sql.Statement#getLargeMaxRows",
    );
    assert_abstract_method_error(
        statement.get_large_update_count().unwrap_err(),
        "get_large_update_count",
        "java.sql.Statement#getLargeUpdateCount",
    );

    let mut statement = DefaultOnlyStatement;
    assert_abstract_method_error(
        statement.set_large_max_rows(1).unwrap_err(),
        "set_large_max_rows",
        "java.sql.Statement#setLargeMaxRows",
    );
    assert_abstract_method_error(
        statement
            .execute_large_update("UPDATE t SET v = 1", GeneratedKeys::None)
            .unwrap_err(),
        "execute_large_update",
        "java.sql.Statement#executeLargeUpdate",
    );
    assert_abstract_method_error(
        statement.execute_large_batch().unwrap_err(),
        "execute_large_batch",
        "java.sql.Statement#executeLargeBatch",
    );
}

// ── Statement：批处理 no-op 默认语义（不得伪装成不支持） ────────────────────

#[test]
fn statement_clear_batch_and_clear_warnings_defaults_are_success_no_ops() {
    let mut statement = DefaultOnlyStatement;
    // clear_* 的默认语义是幂等成功：与 add_batch/execute_batch 的默认不支持互为对照。
    statement
        .clear_batch()
        .expect("clear_batch default is a no-op success");
    statement
        .clear_warnings()
        .expect("clear_warnings default is a no-op success");
}

// ── PreparedStatement：UnsupportedOperation 家族（10 个默认入口） ────────────

#[test]
fn prepared_statement_default_entries_report_exact_unsupported_operations() {
    let prepared = DefaultOnlyPreparedStatement;
    assert_unsupported(prepared.sql().unwrap_err(), "prepared_statement_sql");
    assert_unsupported(
        err_of(prepared.result_set_meta_data()),
        "prepared_statement_result_set_meta_data",
    );
    assert_unsupported(
        err_of(prepared.parameter_meta_data()),
        "prepared_statement_parameter_meta_data",
    );

    let mut prepared = DefaultOnlyPreparedStatement;
    let index = ParameterIndex::new(1).expect("valid 1-based index");
    assert_unsupported(
        prepared
            .set_parameter(druid_rdbc::statement::PreparedParameter {
                index,
                value: druid_rdbc::types::Value::Null,
            })
            .unwrap_err(),
        "prepared_statement_set_parameter",
    );
    assert_unsupported(
        prepared.add_prepared_batch().unwrap_err(),
        "prepared_statement_add_batch",
    );
    assert_unsupported(
        prepared.add_parameter_batch(Vec::new()).unwrap_err(),
        "prepared_statement_add_parameter_batch",
    );
    // no-op 默认先于 batch 入口成功：批处理重置不得被误报为不支持。
    prepared
        .clear_parameters()
        .expect("clear_parameters default is a no-op success");
    prepared
        .clear_prepared_batch()
        .expect("clear_prepared_batch default is a no-op success");
}

#[tokio::test]
async fn prepared_statement_async_default_entries_report_exact_unsupported_operations() {
    let mut prepared = DefaultOnlyPreparedStatement;
    assert_unsupported(
        err_of(prepared.execute_prepared_query().await),
        "prepared_statement_execute_query",
    );
    assert_unsupported(
        prepared.execute_prepared_update().await.unwrap_err(),
        "prepared_statement_execute_update",
    );
    assert_unsupported(
        prepared.execute_prepared().await.unwrap_err(),
        "prepared_statement_execute",
    );
    assert_unsupported(
        prepared.execute_prepared_batch().await.unwrap_err(),
        "prepared_statement_execute_batch",
    );
}

#[test]
fn prepared_input_parameter_stream_defaults_require_native_adapter() {
    let mut prepared = DefaultOnlyPreparedStatement;
    let index = ParameterIndex::new(1).expect("valid 1-based index");
    // 流式 setter 的默认 scalar 投影明确拒绝，不静默降级为 NULL。
    let error = prepared
        .set_input_parameter(
            index,
            PreparedInputParameter::AsciiStream {
                stream: None,
                length: druid_rdbc::resource::RdbcStreamLength::Unspecified,
            },
        )
        .unwrap_err();
    assert_unsupported(error, "prepared_parameter_requires_native_adapter");
}

#[test]
fn prepared_add_input_parameter_batch_preserves_core_unsupported_error() {
    let mut prepared = DefaultOnlyPreparedStatement;
    let index = ParameterIndex::new(1).expect("valid 1-based index");
    let error = prepared
        .add_input_parameter_batch(vec![(
            index,
            PreparedInputParameter::RustValue(druid_rdbc::types::Value::Int(1)),
        )])
        .unwrap_err();
    // add_input_parameter_batch 投影成功后委托 add_parameter_batch，保留其入口身份。
    assert_unsupported(error, "prepared_statement_add_parameter_batch");
}

// ── CallableStatement：UnsupportedOperation 家族（7 个默认入口） ────────────

#[test]
fn callable_statement_default_entries_report_exact_unsupported_operations() {
    let callable = DefaultOnlyCallableStatement;
    let index = CallableParameter::by_index(1).expect("valid callable index");
    let named = CallableParameter::by_name("out_param").expect("valid callable name");

    assert_unsupported(
        callable.was_null().unwrap_err(),
        "callable_statement_was_null",
    );
    // indexed 入口走 out_value core。
    assert_unsupported(
        callable.out_parameter(&index).unwrap_err(),
        "callable_statement_out_value",
    );
    // named 入口默认明确拒绝，不退化为 index 语义。
    assert_unsupported(
        callable.out_parameter(&named).unwrap_err(),
        "callable_statement_named_out_parameter",
    );
    assert_unsupported(
        callable
            .out_parameter_with_type_map(&index, None)
            .unwrap_err(),
        "callable_statement_out_parameter_with_type_map",
    );
    assert_unsupported(
        callable
            .out_parameter_as(&index, &RdbcTargetType::String)
            .unwrap_err(),
        "callable_statement_out_parameter_as",
    );

    let mut callable = DefaultOnlyCallableStatement;
    assert_unsupported(
        callable
            .register_out_parameter(index, CallableOutParameter::new(4))
            .unwrap_err(),
        "callable_statement_register_out_parameter",
    );
    assert_unsupported(
        callable
            .set_named_parameter("in_param", CallableInputParameter::Int(1))
            .unwrap_err(),
        "callable_statement_set_named_parameter",
    );
}

#[test]
fn callable_typed_out_getters_propagate_the_core_unsupported_error() {
    let callable = DefaultOnlyCallableStatement;
    let index = CallableParameter::by_index(1).expect("valid callable index");
    let named = CallableParameter::by_name("out_param").expect("valid callable name");

    // typed getter 链保持 core 错误身份：不回退成类型错误或成功默认值。
    assert_unsupported(
        callable.string_out_parameter(&index).unwrap_err(),
        "callable_statement_out_value",
    );
    assert_unsupported(
        callable.string_out_parameter(&named).unwrap_err(),
        "callable_statement_named_out_parameter",
    );
    assert_unsupported(
        callable.boolean_out_parameter(&index).unwrap_err(),
        "callable_statement_out_value",
    );
    assert_unsupported(
        callable.bytes_out_parameter(&named).unwrap_err(),
        "callable_statement_named_out_parameter",
    );
}

// ── 委派代理不回退成成功（DruidPooled* 委派合同的标准层验收） ────────────────

/// 逐入口显式转发给内部默认实现的代理；模拟池化代理/wrapper 适配层的委派路径。
/// 代理不得吞错、不得把默认不支持转换为成功或泛化错误。
struct DelegatingStatementProxy {
    inner: DefaultOnlyStatement,
}

druid_rdbc::impl_standard_wrapper!(DelegatingStatementProxy => Statement);

#[async_trait::async_trait]
impl Statement for DelegatingStatementProxy {
    fn warnings(&self) -> Result<Option<druid_rdbc::error::SqlWarning>, RdbcError> {
        self.inner.warnings()
    }

    fn cancellation_control(
        &self,
    ) -> Result<Arc<dyn druid_rdbc::statement::StatementCancellation>, RdbcError> {
        self.inner.cancellation_control()
    }

    fn get_update_count(&self) -> Result<Option<i64>, RdbcError> {
        self.inner.get_update_count()
    }

    async fn execute_query(
        &mut self,
        sql: &str,
    ) -> Result<Box<dyn druid_rdbc::result_set::ResultSet>, RdbcError> {
        self.inner.execute_query(sql).await
    }

    async fn close(&mut self) -> Result<(), RdbcError> {
        self.inner.close().await
    }

    async fn execute_batch(&mut self) -> Result<Vec<i64>, RdbcError> {
        self.inner.execute_batch().await
    }
}

#[tokio::test]
async fn delegating_statement_proxy_preserves_default_typing_exactly() {
    let mut proxy = DelegatingStatementProxy {
        inner: DefaultOnlyStatement,
    };

    // UnsupportedOperation 分型：代理转发后变体与 operation 完全相等。
    assert_unsupported(proxy.warnings().unwrap_err(), "statement_warnings");
    assert_unsupported(
        proxy.get_update_count().unwrap_err(),
        "statement_get_update_count",
    );
    assert_unsupported(
        err_of(proxy.execute_query("SELECT 1").await),
        "statement_execute_query",
    );
    assert_unsupported(
        proxy.execute_batch().await.unwrap_err(),
        "statement_execute_batch",
    );

    // 0A000 分型：close 默认同样原样传播。
    assert_feature_not_supported(proxy.close().await.unwrap_err(), "statement_close");

    // 直接调用与代理调用的错误值完全相等（typed source 保留，不发生再包装）。
    let direct = DefaultOnlyStatement.warnings().unwrap_err();
    let via_proxy = proxy.warnings().unwrap_err();
    assert_eq!(direct, via_proxy, "代理转发不得改变默认错误的精确值");
}

#[test]
fn statement_options_default_error_survives_trait_object_dispatch() {
    // 池化代理持有 Box<dyn Statement>：trait-object 分发不得改变默认分型。
    let statement: Box<dyn Statement> = Box::new(DefaultOnlyStatement);
    let error = statement.options().unwrap_err();
    assert_unsupported(error, "statement_options");
}
