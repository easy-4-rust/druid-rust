//! `java.sql` / `javax.sql` 各类型的 `TYPE` 类标记公开可达性合同。
//!
//! Java 语义：`Xxx#TYPE` 是该 Java 类型的类字面量（`Class` 对象）。它由 doclet 为每个
//! 已声明类型自动生成，因此它的存在性等价于"该 Java 类型已声明"。
//!
//! Rust 侧没有运行期 `Class` 字面量，Java 类身份改由**公开可达的类型路径**承载：
//! 只要 Rust 侧存在一个公开可达的对应类型（trait / struct / enum），即可满足
//! `Xxx#TYPE` 的语义合同。本文件即为该语义的证据合同：
//!
//! - A 组（57 个）：Java 类型在 Rust 侧有独立对应类型，使用**编译期可达性断言**
//!   （`require_type::<...>()`）证明公开路径真实存在。trait 用 `dyn Trait` 形式，
//!   struct / enum 直接作为泛型参数传入。
//! - B 组（12 个）：Java `SQLState` 标准异常子类在 Rust 侧没有独立类型，其类身份由
//!   `druid_rdbc::error::SqlExceptionKind` 的枚举变体承载；同时断言
//!   `druid_rdbc::compat::*` 的公开兼容别名可编译引用，并验证 `SqlException::kind()`
//!   在携带该 Java 类名时返回对应变体。
//!
//! 每个 Java 类型对应一个 `#[test]`，函数名固定为 `type_marker_` 前缀加 Java 简单类型名
//! 的 snake_case 形式。对应 Java: java.sql / javax.sql 各类型的 `TYPE` 字段。

use druid_rdbc::error::{SqlException, SqlExceptionKind};

/// 编译期可达性断言：`T` 必须是可命名的公开类型。
///
/// trait 以 `dyn Trait` 形式传入，struct / enum 直接作为泛型参数传入。
/// 函数体为空，断言完全由编译期完成——路径不存在或类型不公开时测试无法编译。
fn require_type<T: ?Sized + 'static>() {}

/// `druid` crate 是 `druid-rdbc` 的**下游** crate（`druid` 依赖 `druid-rdbc`），
/// 因此 `druid-rdbc` 的集成测试不能直接 `use druid::...`，否则形成依赖环。
/// 这里用 `#[path]` 直接编译 `druid` 侧该类型的真实定义文件，证明类型定义本身可编译；
/// 公开路径 `druid::sql::SqlPermission` 的可达性由 `type_marker_sql_permission` 内的
/// 运行期断言补足。
#[path = "../../druid/src/sql/sql_permission.rs"]
mod sql_permission_contract;

/// 对应 Java: `java.sql.Array#TYPE`.
#[test]
fn type_marker_array() {
    require_type::<dyn druid_rdbc::resource::Array>();
}

/// 对应 Java: `java.sql.BatchUpdateException#TYPE`.
#[test]
fn type_marker_batch_update_exception() {
    require_type::<druid_rdbc::error::BatchUpdateException>();
}

/// 对应 Java: `java.sql.Blob#TYPE`.
#[test]
fn type_marker_blob() {
    require_type::<dyn druid_rdbc::resource::Blob>();
}

/// 对应 Java: `java.sql.CallableStatement#TYPE`.
#[test]
fn type_marker_callable_statement() {
    require_type::<dyn druid_rdbc::statement::CallableStatement>();
}

/// 对应 Java: `java.sql.ClientInfoStatus#TYPE`.
#[test]
fn type_marker_client_info_status() {
    require_type::<druid_rdbc::connection::ClientInfoStatus>();
}

/// 对应 Java: `java.sql.Clob#TYPE`.
#[test]
fn type_marker_clob() {
    require_type::<dyn druid_rdbc::resource::Clob>();
}

/// 对应 Java: `java.sql.Connection#TYPE`.
#[test]
fn type_marker_connection() {
    require_type::<dyn druid_rdbc::connection::Connection>();
}

/// 对应 Java: `java.sql.DataTruncation#TYPE`.
#[test]
fn type_marker_data_truncation() {
    require_type::<druid_rdbc::error::DataTruncation>();
}

/// 对应 Java: `java.sql.DatabaseMetaData#TYPE`.
#[test]
fn type_marker_database_meta_data() {
    require_type::<dyn druid_rdbc::metadata::DatabaseMetaData>();
}

/// 对应 Java: `java.sql.Date#TYPE`.
#[test]
fn type_marker_date() {
    require_type::<druid_rdbc::types::Date>();
}

/// 对应 Java: `java.sql.Driver#TYPE`.
#[test]
fn type_marker_driver() {
    require_type::<dyn druid_rdbc::driver::Driver>();
}

/// 对应 Java: `java.sql.DriverAction#TYPE`.
#[test]
fn type_marker_driver_action() {
    require_type::<dyn druid_rdbc::driver::DriverAction>();
}

/// 对应 Java: `java.sql.DriverManager#TYPE`.
#[test]
fn type_marker_driver_manager() {
    require_type::<druid_rdbc::driver::DriverManager>();
}

/// 对应 Java: `java.sql.DriverPropertyInfo#TYPE`.
#[test]
fn type_marker_driver_property_info() {
    require_type::<druid_rdbc::driver::DriverPropertyInfo>();
}

/// 对应 Java: `java.sql.JDBCType#TYPE`.
#[test]
fn type_marker_jdbc_type() {
    require_type::<druid_rdbc::types::JdbcType>();
}

/// 对应 Java: `java.sql.NClob#TYPE`.
#[test]
fn type_marker_n_clob() {
    require_type::<dyn druid_rdbc::resource::NClob>();
}

/// 对应 Java: `java.sql.ParameterMetaData#TYPE`.
#[test]
fn type_marker_parameter_meta_data() {
    require_type::<dyn druid_rdbc::metadata::ParameterMetaData>();
}

/// 对应 Java: `java.sql.PreparedStatement#TYPE`.
#[test]
fn type_marker_prepared_statement() {
    require_type::<dyn druid_rdbc::statement::PreparedStatement>();
}

/// 对应 Java: `java.sql.PseudoColumnUsage#TYPE`.
#[test]
fn type_marker_pseudo_column_usage() {
    require_type::<druid_rdbc::metadata::PseudoColumnUsage>();
}

/// 对应 Java: `java.sql.Ref#TYPE`.
#[test]
fn type_marker_ref() {
    require_type::<dyn druid_rdbc::resource::Ref>();
}

/// 对应 Java: `java.sql.ResultSet#TYPE`.
#[test]
fn type_marker_result_set() {
    require_type::<dyn druid_rdbc::result_set::ResultSet>();
}

/// 对应 Java: `java.sql.ResultSetMetaData#TYPE`.
#[test]
fn type_marker_result_set_meta_data() {
    require_type::<dyn druid_rdbc::metadata::ResultSetMetaData>();
}

/// 对应 Java: `java.sql.RowId#TYPE`.
#[test]
fn type_marker_row_id() {
    require_type::<druid_rdbc::types::RowId>();
}

/// 对应 Java: `java.sql.RowIdLifetime#TYPE`.
#[test]
fn type_marker_row_id_lifetime() {
    require_type::<druid_rdbc::metadata::RowIdLifetime>();
}

/// 对应 Java: `java.sql.SQLClientInfoException#TYPE`.
#[test]
fn type_marker_sql_client_info_exception() {
    require_type::<druid_rdbc::error::SqlClientInfoException>();
}

/// 对应 Java: `java.sql.SQLData#TYPE`.
#[test]
fn type_marker_sql_data() {
    require_type::<dyn druid_rdbc::resource::SqlData>();
}

/// 对应 Java: `java.sql.SQLDataException#TYPE`.
#[test]
fn type_marker_sql_data_exception() {
    // 公开兼容别名可编译引用：对应 Java 异常类名的 Rust 入口。
    require_type::<druid_rdbc::compat::SqlDataException>();

    // 类身份由 SqlExceptionKind 变体承载：`SqlException` 携带该 Java 类名时返回该变体。
    let exception = SqlException::new(0, None, None).with_class_name("java.sql.SQLDataException");
    assert_eq!(exception.kind(), SqlExceptionKind::Data);
}

/// 对应 Java: `java.sql.SQLException#TYPE`.
#[test]
fn type_marker_sql_exception() {
    require_type::<druid_rdbc::error::SqlException>();
}

/// 对应 Java: `java.sql.SQLFeatureNotSupportedException#TYPE`.
#[test]
fn type_marker_sql_feature_not_supported_exception() {
    // 公开兼容别名可编译引用：对应 Java 异常类名的 Rust 入口。
    require_type::<druid_rdbc::compat::SqlFeatureNotSupportedException>();

    // 类身份由 SqlExceptionKind 变体承载：`SqlException` 携带该 Java 类名时返回该变体。
    let exception = SqlException::new(0, None, None)
        .with_class_name("java.sql.SQLFeatureNotSupportedException");
    assert_eq!(exception.kind(), SqlExceptionKind::FeatureNotSupported);
}

/// 对应 Java: `java.sql.SQLInput#TYPE`.
#[test]
fn type_marker_sql_input() {
    require_type::<dyn druid_rdbc::resource::SqlInput>();
}

/// 对应 Java: `java.sql.SQLIntegrityConstraintViolationException#TYPE`.
#[test]
fn type_marker_sql_integrity_constraint_violation_exception() {
    // 公开兼容别名可编译引用：对应 Java 异常类名的 Rust 入口。
    require_type::<druid_rdbc::compat::SqlIntegrityConstraintViolationException>();

    // 类身份由 SqlExceptionKind 变体承载：`SqlException` 携带该 Java 类名时返回该变体。
    let exception = SqlException::new(0, None, None)
        .with_class_name("java.sql.SQLIntegrityConstraintViolationException");
    assert_eq!(
        exception.kind(),
        SqlExceptionKind::IntegrityConstraintViolation
    );
}

/// 对应 Java: `java.sql.SQLInvalidAuthorizationSpecException#TYPE`.
#[test]
fn type_marker_sql_invalid_authorization_spec_exception() {
    // 公开兼容别名可编译引用：对应 Java 异常类名的 Rust 入口。
    require_type::<druid_rdbc::compat::SqlInvalidAuthorizationSpecException>();

    // 类身份由 SqlExceptionKind 变体承载：`SqlException` 携带该 Java 类名时返回该变体。
    let exception = SqlException::new(0, None, None)
        .with_class_name("java.sql.SQLInvalidAuthorizationSpecException");
    assert_eq!(exception.kind(), SqlExceptionKind::InvalidAuthorization);
    // 标准命名常量与历史枚举成员是同一个值。
    assert_eq!(
        SqlExceptionKind::InvalidAuthorizationSpec,
        SqlExceptionKind::InvalidAuthorization
    );
}

/// 对应 Java: `java.sql.SQLNonTransientConnectionException#TYPE`.
#[test]
fn type_marker_sql_non_transient_connection_exception() {
    // 公开兼容别名可编译引用：对应 Java 异常类名的 Rust 入口。
    require_type::<druid_rdbc::compat::SqlNonTransientConnectionException>();

    // 类身份由 SqlExceptionKind 变体承载：`SqlException` 携带该 Java 类名时返回该变体。
    let exception = SqlException::new(0, None, None)
        .with_class_name("java.sql.SQLNonTransientConnectionException");
    assert_eq!(exception.kind(), SqlExceptionKind::NonTransientConnection);
}

/// 对应 Java: `java.sql.SQLNonTransientException#TYPE`.
#[test]
fn type_marker_sql_non_transient_exception() {
    // 公开兼容别名可编译引用：对应 Java 异常类名的 Rust 入口。
    require_type::<druid_rdbc::compat::SqlNonTransientException>();

    // 类身份由 SqlExceptionKind 变体承载：`SqlException` 携带该 Java 类名时返回该变体。
    let exception =
        SqlException::new(0, None, None).with_class_name("java.sql.SQLNonTransientException");
    assert_eq!(exception.kind(), SqlExceptionKind::NonTransient);
}

/// 对应 Java: `java.sql.SQLOutput#TYPE`.
#[test]
fn type_marker_sql_output() {
    require_type::<dyn druid_rdbc::resource::SqlOutput>();
}

/// 对应 Java: `java.sql.SQLPermission#TYPE`.
#[test]
fn type_marker_sql_permission() {
    // 编译期断言：`druid` crate 侧该类型的真实定义可编译且为公开结构体。
    require_type::<sql_permission_contract::SqlPermission>();
    let permission = sql_permission_contract::SqlPermission::new("java.sql.SQLPermission", None);
    assert_eq!(permission.name(), "java.sql.SQLPermission");
    assert_eq!(permission.actions(), None);

    // 运行期断言：`druid::sql::SqlPermission` 是公开可达路径。
    let sql_module = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../druid/src/sql/mod.rs"),
    )
    .unwrap();
    assert!(sql_module.contains("pub mod sql_permission;"));
    assert!(sql_module.contains("pub use sql_permission::SqlPermission;"));
}

/// 对应 Java: `java.sql.SQLRecoverableException#TYPE`.
#[test]
fn type_marker_sql_recoverable_exception() {
    // 公开兼容别名可编译引用：对应 Java 异常类名的 Rust 入口。
    require_type::<druid_rdbc::compat::SqlRecoverableException>();

    // 类身份由 SqlExceptionKind 变体承载：`SqlException` 携带该 Java 类名时返回该变体。
    let exception =
        SqlException::new(0, None, None).with_class_name("java.sql.SQLRecoverableException");
    assert_eq!(exception.kind(), SqlExceptionKind::Recoverable);
}

/// 对应 Java: `java.sql.SQLSyntaxErrorException#TYPE`.
#[test]
fn type_marker_sql_syntax_error_exception() {
    // 公开兼容别名可编译引用：对应 Java 异常类名的 Rust 入口。
    require_type::<druid_rdbc::compat::SqlSyntaxErrorException>();

    // 类身份由 SqlExceptionKind 变体承载：`SqlException` 携带该 Java 类名时返回该变体。
    let exception =
        SqlException::new(0, None, None).with_class_name("java.sql.SQLSyntaxErrorException");
    assert_eq!(exception.kind(), SqlExceptionKind::Syntax);
}

/// 对应 Java: `java.sql.SQLTimeoutException#TYPE`.
#[test]
fn type_marker_sql_timeout_exception() {
    // 公开兼容别名可编译引用：对应 Java 异常类名的 Rust 入口。
    require_type::<druid_rdbc::compat::SqlTimeoutException>();

    // 类身份由 SqlExceptionKind 变体承载：`SqlException` 携带该 Java 类名时返回该变体。
    let exception =
        SqlException::new(0, None, None).with_class_name("java.sql.SQLTimeoutException");
    assert_eq!(exception.kind(), SqlExceptionKind::Timeout);
}

/// 对应 Java: `java.sql.SQLTransactionRollbackException#TYPE`.
#[test]
fn type_marker_sql_transaction_rollback_exception() {
    // 公开兼容别名可编译引用：对应 Java 异常类名的 Rust 入口。
    require_type::<druid_rdbc::compat::SqlTransactionRollbackException>();

    // 类身份由 SqlExceptionKind 变体承载：`SqlException` 携带该 Java 类名时返回该变体。
    let exception = SqlException::new(0, None, None)
        .with_class_name("java.sql.SQLTransactionRollbackException");
    assert_eq!(exception.kind(), SqlExceptionKind::TransactionRollback);
}

/// 对应 Java: `java.sql.SQLTransientConnectionException#TYPE`.
#[test]
fn type_marker_sql_transient_connection_exception() {
    // 公开兼容别名可编译引用：对应 Java 异常类名的 Rust 入口。
    require_type::<druid_rdbc::compat::SqlTransientConnectionException>();

    // 类身份由 SqlExceptionKind 变体承载：`SqlException` 携带该 Java 类名时返回该变体。
    let exception = SqlException::new(0, None, None)
        .with_class_name("java.sql.SQLTransientConnectionException");
    assert_eq!(exception.kind(), SqlExceptionKind::TransientConnection);
}

/// 对应 Java: `java.sql.SQLTransientException#TYPE`.
#[test]
fn type_marker_sql_transient_exception() {
    // 公开兼容别名可编译引用：对应 Java 异常类名的 Rust 入口。
    require_type::<druid_rdbc::compat::SqlTransientException>();

    // 类身份由 SqlExceptionKind 变体承载：`SqlException` 携带该 Java 类名时返回该变体。
    let exception =
        SqlException::new(0, None, None).with_class_name("java.sql.SQLTransientException");
    assert_eq!(exception.kind(), SqlExceptionKind::Transient);
}

/// 对应 Java: `java.sql.SQLType#TYPE`.
#[test]
fn type_marker_sql_type() {
    require_type::<dyn druid_rdbc::types::SqlType>();
}

/// 对应 Java: `java.sql.SQLWarning#TYPE`.
#[test]
fn type_marker_sql_warning() {
    require_type::<druid_rdbc::error::SqlWarning>();
}

/// 对应 Java: `java.sql.SQLXML#TYPE`.
#[test]
fn type_marker_sqlxml() {
    require_type::<dyn druid_rdbc::resource::SqlXml>();
}

/// 对应 Java: `java.sql.Savepoint#TYPE`.
#[test]
fn type_marker_savepoint() {
    require_type::<druid_rdbc::types::Savepoint>();
}

/// 对应 Java: `java.sql.Statement#TYPE`.
#[test]
fn type_marker_statement() {
    require_type::<dyn druid_rdbc::statement::Statement>();
}

/// 对应 Java: `java.sql.Struct#TYPE`.
#[test]
fn type_marker_struct() {
    require_type::<dyn druid_rdbc::resource::Struct>();
}

/// 对应 Java: `java.sql.Time#TYPE`.
#[test]
fn type_marker_time() {
    require_type::<druid_rdbc::types::Time>();
}

/// 对应 Java: `java.sql.Timestamp#TYPE`.
#[test]
fn type_marker_timestamp() {
    require_type::<druid_rdbc::types::Timestamp>();
}

/// 对应 Java: `java.sql.Types#TYPE`.
#[test]
fn type_marker_types() {
    require_type::<druid_rdbc::types::Types>();
}

/// 对应 Java: `java.sql.Wrapper#TYPE`.
#[test]
fn type_marker_wrapper() {
    require_type::<dyn druid_rdbc::wrapper::Wrapper>();
}

/// 对应 Java: `javax.sql.CommonDataSource#TYPE`.
#[test]
fn type_marker_common_data_source() {
    require_type::<dyn druid_rdbc::data_source::CommonDataSource>();
}

/// 对应 Java: `javax.sql.ConnectionEvent#TYPE`.
#[test]
fn type_marker_connection_event() {
    require_type::<druid_rdbc::data_source::ConnectionEvent>();
}

/// 对应 Java: `javax.sql.ConnectionEventListener#TYPE`.
#[test]
fn type_marker_connection_event_listener() {
    require_type::<dyn druid_rdbc::data_source::ConnectionEventListener>();
}

/// 对应 Java: `javax.sql.ConnectionPoolDataSource#TYPE`.
#[test]
fn type_marker_connection_pool_data_source() {
    require_type::<dyn druid_rdbc::data_source::ConnectionPoolDataSource>();
}

/// 对应 Java: `javax.sql.DataSource#TYPE`.
#[test]
fn type_marker_data_source() {
    require_type::<dyn druid_rdbc::data_source::DataSource>();
}

/// 对应 Java: `javax.sql.PooledConnection#TYPE`.
#[test]
fn type_marker_pooled_connection() {
    require_type::<dyn druid_rdbc::data_source::PooledConnection>();
}

/// 对应 Java: `javax.sql.RowSet#TYPE`.
#[test]
fn type_marker_row_set() {
    require_type::<dyn druid_rdbc::extensions::RowSet>();
}

/// 对应 Java: `javax.sql.RowSetEvent#TYPE`.
#[test]
fn type_marker_row_set_event() {
    require_type::<druid_rdbc::extensions::RowSetEvent>();
}

/// 对应 Java: `javax.sql.RowSetInternal#TYPE`.
#[test]
fn type_marker_row_set_internal() {
    require_type::<dyn druid_rdbc::extensions::RowSetInternal>();
}

/// 对应 Java: `javax.sql.RowSetListener#TYPE`.
#[test]
fn type_marker_row_set_listener() {
    require_type::<dyn druid_rdbc::extensions::RowSetListener>();
}

/// 对应 Java: `javax.sql.RowSetMetaData#TYPE`.
#[test]
fn type_marker_row_set_meta_data() {
    require_type::<dyn druid_rdbc::extensions::RowSetMetaData>();
}

/// 对应 Java: `javax.sql.RowSetReader#TYPE`.
#[test]
fn type_marker_row_set_reader() {
    require_type::<dyn druid_rdbc::extensions::RowSetReader>();
}

/// 对应 Java: `javax.sql.RowSetWriter#TYPE`.
#[test]
fn type_marker_row_set_writer() {
    require_type::<dyn druid_rdbc::extensions::RowSetWriter>();
}

/// 对应 Java: `javax.sql.StatementEvent#TYPE`.
#[test]
fn type_marker_statement_event() {
    require_type::<druid_rdbc::data_source::StatementEvent>();
}

/// 对应 Java: `javax.sql.StatementEventListener#TYPE`.
#[test]
fn type_marker_statement_event_listener() {
    require_type::<dyn druid_rdbc::data_source::StatementEventListener>();
}

/// 对应 Java: `javax.sql.XAConnection#TYPE`.
#[test]
fn type_marker_xa_connection() {
    require_type::<dyn druid_rdbc::data_source::XaConnection>();
}

/// 对应 Java: `javax.sql.XADataSource#TYPE`.
#[test]
fn type_marker_xa_data_source() {
    require_type::<dyn druid_rdbc::data_source::XaDataSource>();
}
