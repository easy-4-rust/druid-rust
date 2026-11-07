//! RDBC 默认行为分型验收：Connection 与 javax.sql DataSource 家族。
//!
//! 任务来源：migration-completion-roadmap 4.3。本文件覆盖：
//! 1. Connection trait 全部默认入口的精确分型（`UnsupportedOperation` / `0A000` /
//!    `ClientInfoException` / `InvalidArgument`）。
//! 2. CommonDataSource / DataSource / ConnectionPoolDataSource / XaDataSource /
//!    PooledConnection / XaConnection 的默认凭据入口与监听器入口分型。
//! 3. NULL 三态语义：可空凭据部分 NULL、NULL client-info properties、
//!    NULL generated keys 请求的默认行为。
//! 4. 批处理默认语义：`exec_batch` 部分失败保留无损更新计数并保留 typed cause。
//! 5. 资源生命周期默认语义：close/is_closed 默认 fail-closed（0A000），
//!    `rdbc_resource_closed`（HY010）的精确分型。
//! 6. 代理路径不回退成成功：dispatch 一次性入口把默认 `UnsupportedOperation`
//!    原样保留在 `DispatchError::OperationFailed.source` 中。

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use druid_rdbc::connection::Connection;
use druid_rdbc::data_source::{
    CommonDataSource, ConnectionPoolDataSource, DataSource, PooledConnection, XaConnection,
    XaDataSource,
};
use druid_rdbc::dispatch::{
    dispatch_fetch, DispatchError, DriverKind, StaticDispatchDriver, StaticDispatchTable,
};
use druid_rdbc::driver::ConnectionProperties;
use druid_rdbc::error::{RdbcError, RdbcErrorKind};
use druid_rdbc::statement::{ExecResult, GeneratedKeys, StatementOptions};
use druid_rdbc::types::{Savepoint, Value};
use druid_rdbc::wrapper::{StandardUnwrapped, Wrapper};

// ── 共享精确断言 ─────────────────────────────────────────────────────────────

/// 提取错误值；Ok 类型多为 owned 句柄，没有 Debug。
fn err_of<T>(result: Result<T, RdbcError>) -> RdbcError {
    match result {
        Ok(_) => panic!("expected an error, got Ok"),
        Err(error) => error,
    }
}

/// 提取 dispatch 层错误值；错误类型是 DispatchError 而非 RdbcError。
fn dispatch_err_of<T>(result: Result<T, DispatchError>) -> DispatchError {
    match result {
        Ok(_) => panic!("expected a dispatch error, got Ok"),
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
        "java.lang.UnsupportedOperationException"
    );
    assert_eq!(error.kind(), RdbcErrorKind::UnsupportedOperation);
}

/// 断言精确的 `0A000` feature-not-supported。
fn assert_feature_not_supported(error: RdbcError, operation: &str) {
    let RdbcError::SqlException(ref exception) = error else {
        panic!("expected SQLFeatureNotSupportedException({operation}), got {error:?}");
    };
    assert_eq!(exception.sql_state(), Some("0A000"));
    assert_eq!(
        exception.class_name(),
        "java.sql.SQLFeatureNotSupportedException"
    );
    assert!(exception.is_instance_of("java.sql.SQLNonTransientException"));
    let expected = format!("RDBC operation is not supported: {operation}");
    assert_eq!(exception.message(), Some(expected.as_str()));
    assert_eq!(error.kind(), RdbcErrorKind::SqlFeatureNotSupported);
}

// ── 最小默认实现 ─────────────────────────────────────────────────────────────

struct DefaultOnlyConnection;

druid_rdbc::impl_standard_wrapper!(DefaultOnlyConnection => Connection);

impl Connection for DefaultOnlyConnection {}

/// 首次 exec 成功、第二次失败的探针连接；用于批处理部分失败语义。
struct FailingBatchConnection {
    calls: AtomicUsize,
}

druid_rdbc::impl_standard_wrapper!(FailingBatchConnection => Connection);

#[async_trait::async_trait]
impl Connection for FailingBatchConnection {
    async fn exec(&mut self, _sql: &str, _params: Vec<Value>) -> Result<ExecResult, RdbcError> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        if call == 0 {
            Ok(ExecResult {
                rows_affected: 3,
                last_insert_id: None,
                row_count: None,
            })
        } else {
            Err(RdbcError::UnsupportedOperation {
                operation: "connection_exec_probe_second_command",
            })
        }
    }
}

// ── Connection：UnsupportedOperation 家族逐入口精确断言 ─────────────────────

#[test]
fn connection_sync_default_entries_report_exact_unsupported_operations() {
    let connection = DefaultOnlyConnection;
    assert_unsupported(
        err_of(connection.driver_major_version()),
        "connection_driver_major_version",
    );
    assert_unsupported(
        err_of(connection.driver_minor_version()),
        "connection_driver_minor_version",
    );
    assert_unsupported(err_of(connection.auto_commit()), "connection_auto_commit");
    assert_unsupported(err_of(connection.read_only()), "connection_read_only");
    assert_unsupported(
        err_of(connection.client_info("user")),
        "connection_client_info",
    );
    assert_unsupported(
        err_of(connection.network_timeout()),
        "connection_network_timeout",
    );
    assert_unsupported(err_of(connection.type_map()), "connection_type_map");
    assert_unsupported(
        err_of(connection.transaction_isolation()),
        "connection_transaction_isolation",
    );
    assert_unsupported(err_of(connection.holdability()), "connection_holdability");
    assert_unsupported(err_of(connection.catalog()), "connection_catalog");
    assert_unsupported(err_of(connection.schema()), "connection_schema");
    assert_unsupported(err_of(connection.driver_name()), "connection_driver_name");

    let mut connection = DefaultOnlyConnection;
    // rollback_to 需要一个 Savepoint；这里通过不支持的入口先验证 typed 拒绝。
    let savepoint = Savepoint {
        id: 1,
        name: Some("sp1".to_owned()),
    };
    assert_unsupported(
        err_of(futures::executor::block_on(
            connection.rollback_to(&savepoint),
        )),
        "connection_rollback_to",
    );
}

#[tokio::test]
async fn connection_async_default_entries_report_exact_unsupported_operations() {
    let mut connection = DefaultOnlyConnection;
    assert_unsupported(
        err_of(
            connection
                .create_statement(StatementOptions::default())
                .await,
        ),
        "connection_create_statement",
    );
    assert_unsupported(
        err_of(connection.exec("UPDATE t SET v = 1", Vec::new()).await),
        "connection_exec",
    );
    assert_unsupported(
        err_of(connection.fetch("SELECT 1", Vec::new()).await),
        "connection_fetch",
    );
    assert_unsupported(
        err_of(
            connection
                .prepare_statement("SELECT 1", StatementOptions::default())
                .await,
        ),
        "connection_prepare_statement",
    );
    assert_unsupported(
        err_of(
            connection
                .prepare_call("CALL p()", StatementOptions::default())
                .await,
        ),
        "connection_prepare_call",
    );
    assert_unsupported(
        err_of(connection.database_meta_data().await),
        "connection_database_meta_data",
    );
    assert_unsupported(err_of(connection.commit().await), "connection_commit");
    assert_unsupported(err_of(connection.rollback().await), "connection_rollback");
    assert_unsupported(
        err_of(connection.set_savepoint().await),
        "connection_set_savepoint",
    );
    assert_unsupported(
        err_of(connection.set_savepoint_named("sp").await),
        "connection_set_savepoint_named",
    );
    assert_unsupported(
        err_of(connection.release_savepoint(&savepoint()).await),
        "connection_release_savepoint",
    );
    assert_unsupported(
        err_of(connection.set_auto_commit(false).await),
        "connection_set_auto_commit",
    );
    assert_unsupported(
        err_of(connection.set_read_only(true).await),
        "connection_set_read_only",
    );
    assert_unsupported(
        err_of(connection.set_network_timeout(Duration::from_secs(1)).await),
        "connection_set_network_timeout",
    );
    assert_unsupported(
        err_of(
            connection
                .set_type_map(druid_rdbc::types::RdbcTypeMap::default())
                .await,
        ),
        "connection_set_type_map",
    );
    assert_unsupported(
        err_of(
            connection
                .set_transaction_isolation(
                    druid_rdbc::connection::TransactionIsolation::SERIALIZABLE,
                )
                .await,
        ),
        "connection_set_transaction_isolation",
    );
    assert_unsupported(
        err_of(
            connection
                .set_holdability(druid_rdbc::statement::ResultSetHoldability::HoldOverCommit)
                .await,
        ),
        "connection_set_holdability",
    );
    assert_unsupported(
        err_of(connection.set_catalog(Some("c")).await),
        "connection_set_catalog",
    );
    assert_unsupported(
        err_of(connection.set_schema(Some("s")).await),
        "connection_set_schema",
    );
    assert_unsupported(err_of(connection.warnings().await), "connection_warnings");
    assert_unsupported(
        err_of(connection.clear_warnings().await),
        "connection_clear_warnings",
    );
    assert_unsupported(err_of(connection.is_valid(1).await), "connection_is_valid");
}

/// 构造匿名 Savepoint 辅助；`set_savepoint` 默认不支持所以无法经连接获取。
fn savepoint() -> Savepoint {
    Savepoint { id: 1, name: None }
}

// ── Connection：0A000 feature-not-supported 家族 ────────────────────────────

#[tokio::test]
async fn connection_feature_default_entries_report_exact_0a000() {
    let connection = DefaultOnlyConnection;
    assert_feature_not_supported(err_of(connection.is_closed()), "connection_is_closed");

    let mut connection = DefaultOnlyConnection;
    assert_feature_not_supported(err_of(connection.close().await), "connection_close");
    // LOB/Struct/Array 工厂默认全部按 JDBC 语义报 0A000，并保留 None 输入语义。
    assert_feature_not_supported(
        err_of(connection.create_struct(None, None).await),
        "Connection#create_struct",
    );
    assert_feature_not_supported(
        err_of(connection.create_blob().await),
        "connection_create_blob",
    );
    assert_feature_not_supported(
        err_of(connection.create_clob().await),
        "connection_create_clob",
    );
    assert_feature_not_supported(
        err_of(connection.create_n_clob().await),
        "connection_create_n_clob",
    );
    assert_feature_not_supported(
        err_of(connection.create_sql_xml().await),
        "connection_create_sql_xml",
    );
    assert_feature_not_supported(
        err_of(connection.create_array_of(None, None).await),
        "connection_create_array_of",
    );
    assert_feature_not_supported(
        err_of(connection.client_info_properties().await),
        "connection_client_info_properties",
    );
}

// ── Connection：client-info 默认分型（ClientInfoException 包装） ────────────

#[tokio::test]
async fn connection_set_client_info_wraps_0a000_into_client_info_exception() {
    let mut connection = DefaultOnlyConnection;
    let error = err_of(connection.set_client_info("app.name", Some("v")).await);
    let RdbcError::ClientInfoException {
        failed_properties,
        cause,
    } = &error
    else {
        panic!("expected ClientInfoException, got {error:?}");
    };
    assert_eq!(
        failed_properties.get("app.name").map(String::as_str),
        Some("REASON_UNKNOWN_PROPERTY"),
        "失败属性必须保留 JDBC 状态名，不得伪装成功"
    );
    // typed source 保留 0A000 分型：默认实现在 class_name 上仍可追溯到
    // SQLFeatureNotSupportedException。
    assert_eq!(error.class_name(), "java.sql.SQLClientInfoException");
    let RdbcError::SqlException(exception) = cause.as_ref() else {
        panic!("expected typed 0A000 source, got {cause:?}");
    };
    assert_eq!(exception.sql_state(), Some("0A000"));
    assert!(exception
        .message()
        .is_some_and(|message| message.contains("connection_set_client_info")));
    assert_eq!(error.kind(), RdbcErrorKind::SqlException);
}

#[tokio::test]
async fn connection_set_client_info_properties_rejects_null_and_propagates_typed_failure() {
    let mut connection = DefaultOnlyConnection;
    // NULL properties 是参数错误，明确拒绝；不静默当空集合清除。
    let error = err_of(connection.set_client_info_properties(None).await);
    let RdbcError::ClientInfoException {
        failed_properties,
        cause,
    } = &error
    else {
        panic!("expected ClientInfoException for NULL properties, got {error:?}");
    };
    assert!(failed_properties.is_empty(), "NULL 输入不产生失败属性负载");
    let RdbcError::InvalidArgument(message) = cause.as_ref() else {
        panic!("expected InvalidArgument source, got {cause:?}");
    };
    assert!(message.contains("client info properties must not be NULL"));

    // Some(properties) 默认先读快照：client_info_properties 默认 0A000 被包装，
    // 失败负载覆盖全部请求属性，不回滚也不宣称成功。
    let properties = HashMap::from([("app.name".to_owned(), "v".to_owned())]);
    let error = err_of(
        connection
            .set_client_info_properties(Some(&properties))
            .await,
    );
    let RdbcError::ClientInfoException {
        failed_properties,
        cause,
    } = &error
    else {
        panic!("expected ClientInfoException for default snapshot failure, got {error:?}");
    };
    assert_eq!(
        failed_properties.get("app.name").map(String::as_str),
        Some("REASON_UNKNOWN"),
    );
    let RdbcError::SqlException(exception) = cause.as_ref() else {
        panic!("expected typed 0A000 source, got {cause:?}");
    };
    assert_eq!(exception.sql_state(), Some("0A000"));
    assert!(exception
        .message()
        .is_some_and(|message| message.contains("connection_client_info_properties")));
}

// ── Connection：NULL 三态派生入口 ───────────────────────────────────────────

#[tokio::test]
async fn connection_nullable_generated_keys_request_delegates_or_rejects_precisely() {
    let mut connection = DefaultOnlyConnection;
    // None 请求委托普通准备入口，保留 connection_prepare_statement 分型。
    assert_unsupported(
        err_of(
            connection
                .prepare_statement_with_generated_keys(
                    "SELECT 1",
                    StatementOptions::default(),
                    GeneratedKeys::None,
                )
                .await,
        ),
        "connection_prepare_statement",
    );
    // 非 None 请求在创建句柄前明确拒绝，不遗留底层资源。
    assert_unsupported(
        err_of(
            connection
                .prepare_statement_with_generated_keys(
                    "INSERT INTO t VALUES (1)",
                    StatementOptions::default(),
                    GeneratedKeys::ReturnGeneratedKeys,
                )
                .await,
        ),
        "connection_prepare_statement_generated_keys",
    );
}

#[tokio::test]
async fn connection_begin_abort_ping_delegate_their_core_entry_errors() {
    let mut connection = DefaultOnlyConnection;
    // begin 默认 = 关闭 auto-commit：保留 set_auto_commit 分型。
    assert_unsupported(
        err_of(connection.begin().await),
        "connection_set_auto_commit",
    );
    // abort 默认 = 幂等 close：保留 close 的 0A000 分型。
    assert_feature_not_supported(err_of(connection.abort().await), "connection_close");
    // ping 默认经 is_valid：保留 is_valid 分型，不伪造连通。
    assert_unsupported(err_of(connection.ping().await), "connection_is_valid");
    // database_product_name 默认经 database_meta_data：保留 metadata 入口分型。
    assert_unsupported(
        err_of(connection.database_product_name().await),
        "connection_database_meta_data",
    );
}

// ── Connection：批处理默认语义（无损计数 + typed cause） ────────────────────

#[tokio::test]
async fn connection_exec_batch_default_aggregation_preserves_partial_counts_and_cause() {
    let mut connection = FailingBatchConnection {
        calls: AtomicUsize::new(0),
    };
    let error = err_of(
        connection
            .exec_batch(vec![
                ("UPDATE a SET v = 1".to_owned(), Vec::new()),
                ("UPDATE b SET v = 2".to_owned(), Vec::new()),
                ("UPDATE c SET v = 3".to_owned(), Vec::new()),
            ])
            .await,
    );
    let RdbcError::BatchUpdateException {
        update_counts,
        cause,
    } = &error
    else {
        panic!("expected BatchUpdateException, got {error:?}");
    };
    // 部分失败保留已成功的无损 64 位计数，不把剩余命令伪造成成功。
    assert_eq!(update_counts.large(), &[3_i64]);
    let RdbcError::UnsupportedOperation { operation } = cause.as_ref() else {
        panic!("expected typed cause, got {cause:?}");
    };
    assert_eq!(*operation, "connection_exec_probe_second_command");
    assert_eq!(error.kind(), RdbcErrorKind::BatchUpdateException);
}

#[tokio::test]
async fn connection_exec_prepared_batch_propagates_prepared_core_error() {
    use druid_rdbc::statement::{ParameterIndex, PreparedParameter, PreparedStatement};

    struct DefaultOnlyPreparedStatement;
    // macro 的 kind 参数只接受单段 ident 字面量（PreparedStatement/Statement 等）。
    druid_rdbc::impl_standard_wrapper!(DefaultOnlyPreparedStatement => PreparedStatement);
    impl druid_rdbc::statement::Statement for DefaultOnlyPreparedStatement {}
    impl PreparedStatement for DefaultOnlyPreparedStatement {}

    let mut connection = DefaultOnlyConnection;
    let mut prepared = DefaultOnlyPreparedStatement;
    // Connection 便捷批处理先清批（no-op 成功），再在加入参数批次处保留
    // prepared_statement_add_parameter_batch 的精确分型。
    let error = err_of(
        connection
            .exec_prepared_batch(&mut prepared, vec![vec![Value::Int(1)]])
            .await,
    );
    assert_unsupported(error, "prepared_statement_add_parameter_batch");

    // PreparedParameter 直接路径同样保留 execute_prepared_batch 分型。
    let mut prepared = DefaultOnlyPreparedStatement;
    let index = ParameterIndex::new(1).expect("valid 1-based index");
    prepared
        .add_parameter_batch(vec![PreparedParameter {
            index,
            value: Value::Int(1),
        }])
        .unwrap_err();
    assert_unsupported(
        err_of(prepared.execute_prepared_batch().await),
        "prepared_statement_execute_batch",
    );
}

// ── DataSource 家族：默认凭据与监听器入口 ───────────────────────────────────

struct OnlyCredentiallessDataSource;

druid_rdbc::impl_standard_wrapper!(OnlyCredentiallessDataSource => DataSource);

impl CommonDataSource for OnlyCredentiallessDataSource {}

#[async_trait::async_trait]
impl DataSource for OnlyCredentiallessDataSource {
    async fn connection(&self) -> Result<Box<dyn Connection>, RdbcError> {
        Err(RdbcError::Other("credentialless path invoked".to_owned()))
    }
}

#[tokio::test]
async fn data_source_nullable_credentials_default_three_states() {
    let data_source = OnlyCredentiallessDataSource;
    // (None, None) 委托无凭据入口：sentinel 错误原样返回，没有 0A000 包装。
    let error = err_of(data_source.connection().await);
    let RdbcError::Other(message) = &error else {
        panic!("expected sentinel, got {error:?}");
    };
    assert_eq!(message, "credentialless path invoked");
    let error = err_of(
        data_source
            .connection_with_nullable_credentials(None, None)
            .await,
    );
    assert_eq!(
        error,
        RdbcError::Other("credentialless path invoked".to_owned())
    );

    // (Some, Some) 委托凭据入口：默认 0A000。
    assert_feature_not_supported(
        err_of(
            data_source
                .connection_with_credentials("user", "pass")
                .await,
        ),
        "data_source_connection_with_credentials",
    );
    // 部分 NULL：既不借用无凭据路径也不猜密码语义，在获取前精确 0A000。
    assert_feature_not_supported(
        err_of(
            data_source
                .connection_with_nullable_credentials(Some("user"), None)
                .await,
        ),
        "data_source_connection_with_nullable_credentials",
    );
    assert_feature_not_supported(
        err_of(
            data_source
                .connection_with_nullable_credentials(None, Some("pass"))
                .await,
        ),
        "data_source_connection_with_nullable_credentials",
    );
}

#[test]
fn common_data_source_default_entries_report_exact_typing() {
    struct DefaultOnlyCommonDataSource;
    impl CommonDataSource for DefaultOnlyCommonDataSource {}

    let mut data_source = DefaultOnlyCommonDataSource;
    assert_unsupported(
        data_source
            .set_login_timeout(Duration::from_secs(1))
            .unwrap_err(),
        "common_data_source_set_login_timeout",
    );
    assert_feature_not_supported(
        data_source.set_log_writer(None).unwrap_err(),
        "common_data_source_set_log_writer",
    );
    assert_feature_not_supported(
        data_source.get_parent_logger().unwrap_err(),
        "common_data_source_get_parent_logger",
    );
    // 非 fail-closed 的默认读取保持成功默认值：login timeout 未配置 = None。
    assert_eq!(
        data_source
            .try_login_timeout()
            .expect("readable login timeout"),
        None
    );
    assert!(data_source.get_log_writer().is_none());
    // 无 writer 时诊断写入是 no-op 成功，不伪造 I/O 结果。
    data_source
        .write_diagnostic("probe", &RdbcError::PoolClosed)
        .expect("diagnostic without writer is a no-op success");
}

#[tokio::test]
async fn pooled_connection_default_listener_and_close_entries_report_exact_0a000() {
    struct DefaultOnlyPooledConnection;
    #[async_trait::async_trait]
    impl PooledConnection for DefaultOnlyPooledConnection {
        async fn connection(&mut self) -> Result<Box<dyn Connection>, RdbcError> {
            Err(RdbcError::PoolClosed)
        }
    }

    use druid_rdbc::data_source::{
        ConnectionEvent, ConnectionEventListener, StatementEvent, StatementEventListener,
    };
    struct NoopListener;
    impl ConnectionEventListener for NoopListener {
        fn connection_closed(&self, _event: &ConnectionEvent) {}
        fn connection_error_occurred(&self, _event: &ConnectionEvent) {}
    }
    impl StatementEventListener for NoopListener {
        fn statement_closed(&self, _event: &StatementEvent) {}
        fn statement_error_occurred(&self, _event: &StatementEvent) {}
    }

    let mut pooled = DefaultOnlyPooledConnection;
    let connection_listener: Arc<dyn ConnectionEventListener> = Arc::new(NoopListener);
    let statement_listener: Arc<dyn StatementEventListener> = Arc::new(NoopListener);

    assert_feature_not_supported(
        pooled
            .add_connection_event_listener(Arc::clone(&connection_listener))
            .unwrap_err(),
        "pooled_connection_add_connection_event_listener",
    );
    assert_feature_not_supported(
        pooled
            .remove_connection_event_listener(&connection_listener)
            .unwrap_err(),
        "pooled_connection_remove_connection_event_listener",
    );
    assert_feature_not_supported(
        pooled
            .add_statement_event_listener(Arc::clone(&statement_listener))
            .unwrap_err(),
        "pooled_connection_add_statement_event_listener",
    );
    assert_feature_not_supported(
        pooled
            .remove_statement_event_listener(&statement_listener)
            .unwrap_err(),
        "pooled_connection_remove_statement_event_listener",
    );
    assert_feature_not_supported(err_of(pooled.close().await), "pooled_connection_close");
}

#[tokio::test]
async fn data_source_family_credential_defaults_report_exact_0a000() {
    struct DefaultOnlyConnectionPoolDataSource;
    impl CommonDataSource for DefaultOnlyConnectionPoolDataSource {}
    #[async_trait::async_trait]
    impl ConnectionPoolDataSource for DefaultOnlyConnectionPoolDataSource {
        async fn pooled_connection(&self) -> Result<Box<dyn PooledConnection>, RdbcError> {
            Err(RdbcError::PoolClosed)
        }
    }

    struct DefaultOnlyXaDataSource;
    impl CommonDataSource for DefaultOnlyXaDataSource {}
    #[async_trait::async_trait]
    impl XaDataSource for DefaultOnlyXaDataSource {
        async fn xa_connection(
            &self,
        ) -> Result<Box<dyn druid_rdbc::data_source::XaConnection>, RdbcError> {
            Err(RdbcError::PoolClosed)
        }
    }

    let pool = DefaultOnlyConnectionPoolDataSource;
    assert_feature_not_supported(
        err_of(
            pool.pooled_connection_with_credentials("user", "pass")
                .await,
        ),
        "connection_pool_data_source_pooled_connection_with_credentials",
    );
    let xa = DefaultOnlyXaDataSource;
    assert_feature_not_supported(
        err_of(xa.xa_connection_with_credentials("user", "pass").await),
        "xa_data_source_xa_connection_with_credentials",
    );
}

#[tokio::test]
async fn xa_connection_default_xa_resource_reports_typed_xa_error_with_0a000_source() {
    struct ContractXaConnection;

    #[async_trait::async_trait]
    impl PooledConnection for ContractXaConnection {
        async fn connection(&mut self) -> Result<Box<dyn Connection>, RdbcError> {
            Err(RdbcError::PoolClosed)
        }
    }
    impl XaConnection for ContractXaConnection {
        fn xa_resource_name(&self) -> &str {
            "contract-xa"
        }
    }

    let mut connection = ContractXaConnection;
    // Ok 类型是 &mut dyn XaResource（无 Debug），用 match 提取错误。
    let error = match connection.xa_resource() {
        Ok(_) => panic!("expected XaError for default xa_resource"),
        Err(error) => error,
    };
    // XA 默认不支持 = XAER_RMERR + 保留 0A000 typed source，不是本地事务替代。
    assert_eq!(
        error.message(),
        "XA operation is not supported: xa_connection_xa_resource"
    );
    let source = error.source_error().expect("typed 0A000 source preserved");
    assert_feature_not_supported(source.clone(), "xa_connection_xa_resource");
}

// ── 生命周期默认分型：HY010 资源失效错误 ────────────────────────────────────

#[test]
fn rdbc_resource_closed_error_carries_exact_hy010_typing() {
    // free/失效后继续使用的标准分型：SqlException + HY010，kind 是普通 SqlException。
    let error = RdbcError::rdbc_resource_closed("Blob");
    let RdbcError::SqlException(exception) = &error else {
        panic!("expected SqlException, got {error:?}");
    };
    assert_eq!(exception.sql_state(), Some("HY010"));
    assert_eq!(
        exception.message(),
        Some("Blob has been freed or invalidated")
    );
    assert_eq!(error.kind(), RdbcErrorKind::SqlException);
}

// ── 代理路径：dispatch 一次性入口不回退成成功 ───────────────────────────────

struct DefaultOnlyDispatchDriver;

#[async_trait::async_trait]
impl StaticDispatchDriver for DefaultOnlyDispatchDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::Sqlx
    }

    fn name(&self) -> &str {
        "default-typing-probe"
    }

    async fn connect(
        &self,
        _url: &str,
        _properties: &ConnectionProperties,
    ) -> Result<Box<dyn Connection>, RdbcError> {
        Ok(Box::new(DefaultOnlyConnection))
    }
}

#[tokio::test]
async fn dispatch_one_shot_preserves_default_unsupported_operation_as_typed_source() {
    let mut table = StaticDispatchTable::new();
    table.register(Arc::new(DefaultOnlyDispatchDriver));
    let properties = ConnectionProperties::new();

    // fetch 默认不支持：代理保留 OperationFailed{operation="fetch"} + 完整 typed source，
    // 不吞错也不把默认不支持转换为成功或泛化 Other。
    let error = dispatch_err_of(
        dispatch_fetch(
            &table,
            DriverKind::Sqlx,
            "default-typing:",
            &properties,
            "SELECT 1",
            Vec::new(),
        )
        .await,
    );
    let DispatchError::OperationFailed {
        kind,
        operation,
        source,
    } = &error
    else {
        panic!("expected OperationFailed, got {error:?}");
    };
    assert_eq!(*kind, DriverKind::Sqlx);
    assert_eq!(*operation, "fetch");
    // typed source 与直接调用 Connection::fetch 默认入口的错误完全相等。
    assert_unsupported((**source).clone(), "connection_fetch");
}

#[tokio::test]
async fn connection_exec_batch_via_default_connection_aggregates_exec_errors() {
    // DefaultOnlyConnection：exec 全部默认不支持；批处理聚合为 BatchUpdateException，
    // update_counts 为空且 cause 保留 connection_exec 分型。
    let mut connection = DefaultOnlyConnection;
    let error = err_of(
        connection
            .exec_batch(vec![("UPDATE t SET v = 1".to_owned(), Vec::new())])
            .await,
    );
    let RdbcError::BatchUpdateException {
        update_counts,
        cause,
    } = &error
    else {
        panic!("expected BatchUpdateException, got {error:?}");
    };
    assert!(update_counts.large().is_empty());
    assert_unsupported(*cause.clone(), "connection_exec");
}

#[test]
fn wrapper_identity_is_preserved_for_default_connection() {
    // DefaultOnlyConnection 的 Wrapper 只认 Connection 目标：其余目标默认 0A000。
    let connection = DefaultOnlyConnection;
    let unknown_target = Some(std::any::TypeId::of::<dyn druid_rdbc::statement::Statement>());
    assert!(!connection
        .is_wrapper_for(unknown_target)
        .expect("is_wrapper_for default answers false"),);
    let error = err_of(connection.unwrap(unknown_target));
    assert_feature_not_supported(error, "wrapper_unwrap_target");

    let mut connection = DefaultOnlyConnection;
    let error = err_of(connection.unwrap_mut(unknown_target));
    assert_feature_not_supported(error, "wrapper_unwrap_mut_target");

    // NULL 目标是参数错误：明确拒绝而非 0A000。
    let error = err_of(connection.unwrap(None));
    let RdbcError::InvalidArgument(message) = &error else {
        panic!("expected InvalidArgument for NULL wrapper target, got {error:?}");
    };
    assert!(message.contains("wrapper target must not be null"));

    // Wrapper 自身目标始终可解包（canonical identity 保持）。
    let wrapper_target = Some(std::any::TypeId::of::<dyn Wrapper>());
    assert!(connection
        .is_wrapper_for(wrapper_target)
        .expect("self wrapper target"));
    assert!(matches!(
        connection
            .unwrap(wrapper_target)
            .expect("unwrap wrapper target"),
        StandardUnwrapped::Wrapper(_)
    ));
}
