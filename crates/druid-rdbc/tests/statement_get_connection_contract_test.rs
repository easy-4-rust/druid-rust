//! `Statement#getConnection` 的默认入口契约测试。
//!
//! 对应 Java：`java.sql.Statement#getConnection` 返回创建该语句的
//! `Connection`；`java.sql.PreparedStatement#getConnection` 与
//! `java.sql.CallableStatement#getConnection` 都继承该方法，语义一致。
//!
//! Rust 侧在 `druid_rdbc::statement::Statement` 上提供默认实现：默认实现
//! 无法知道语句的创建来源，因此报告精确的
//! `RdbcError::UnsupportedOperation { operation: "statement_get_connection" }`，
//! 与 `ResultSet::get_statement` 的 `result_set_get_statement` 约定一致。
//! `PreparedStatement` 与 `CallableStatement` 继承本方法，因此三行 Java
//! identity 共用同一个入口与同一个 operation 名称。

use druid_rdbc::error::RdbcError;
use druid_rdbc::statement::{CallableStatement, PreparedStatement, Statement};

/// 默认 `get_connection` 必须报告精确的 unsupported operation。
///
/// Java 的 `Statement`/`PreparedStatement`/`CallableStatement` 都通过继承
/// 共享同一个 `getConnection` 入口；Rust 侧三行 identity 共用
/// `druid_rdbc::statement::Statement::get_connection` 的默认实现，因此
/// operation 名称必须精确一致，不能退化成 `Ok(None)` 或泛化错误。
#[test]
fn statement_get_connection_reports_precise_unsupported_operation() {
    /// 最小的 `Statement` 实现：只提供 `Wrapper` 身份，不覆盖任何默认方法。
    struct MinimalStatement;

    druid_rdbc::impl_standard_wrapper!(MinimalStatement => Statement);

    #[async_trait::async_trait]
    impl Statement for MinimalStatement {}

    /// 最小的 `PreparedStatement` 实现：继承 `Statement` 的默认实现。
    struct MinimalPreparedStatement;

    druid_rdbc::impl_standard_wrapper!(MinimalPreparedStatement => PreparedStatement);

    #[async_trait::async_trait]
    impl Statement for MinimalPreparedStatement {}

    #[async_trait::async_trait]
    impl PreparedStatement for MinimalPreparedStatement {}

    /// 最小的 `CallableStatement` 实现：继承 `Statement` 的默认实现。
    struct MinimalCallableStatement;

    druid_rdbc::impl_standard_wrapper!(MinimalCallableStatement => CallableStatement);

    #[async_trait::async_trait]
    impl Statement for MinimalCallableStatement {}

    #[async_trait::async_trait]
    impl PreparedStatement for MinimalCallableStatement {}

    #[async_trait::async_trait]
    impl CallableStatement for MinimalCallableStatement {}

    // Java: java.sql.Statement#getConnection()
    assert_precise_unsupported(
        MinimalStatement.get_connection(),
        "java.sql.Statement#getConnection()",
    );

    // Java: java.sql.PreparedStatement#getConnection()@java.sql.Statement
    assert_precise_unsupported(
        MinimalPreparedStatement.get_connection(),
        "java.sql.PreparedStatement#getConnection()@java.sql.Statement",
    );

    // Java: java.sql.CallableStatement#getConnection()@java.sql.Statement
    assert_precise_unsupported(
        MinimalCallableStatement.get_connection(),
        "java.sql.CallableStatement#getConnection()@java.sql.Statement",
    );
}

/// 断言 `get_connection` 返回精确的 unsupported operation 错误。
///
/// 参数 result 为待检查的调用结果；identity 为出错的 Java identity 文本，
/// 仅用于失败信息定位。返回类型不要求实现 `Debug`，因为成功值是
/// `Box<dyn Connection>`，调用方只需确认错误形态。
fn assert_precise_unsupported<T>(result: Result<T, RdbcError>, identity: &str) {
    match result {
        Err(RdbcError::UnsupportedOperation { operation }) => {
            assert_eq!(
                operation, "statement_get_connection",
                "{identity} 必须报告精确的 statement_get_connection"
            );
        }
        Err(other) => panic!("{identity} 返回了非预期错误: {other:?}"),
        Ok(_) => panic!("{identity} 默认实现必须报告 unsupported operation"),
    }
}
