//! `java.sql.DatabaseMetaData` / `java.sql.ParameterMetaData` PARTIAL 缺口的 adapter 层契约测试。
//!
//! 数据来源：`docs/verification/rdbc-first/java8-method-evidence.tsv`，
//! 过滤条件为 `owner ∈ {java.sql.DatabaseMetaData, java.sql.ParameterMetaData}`
//! 且 `capability=PARTIAL` 且 `adapter=UNASSESSED`，共 23 个 identity（DMD 13 + PMD 10）。
//!
//! 这 23 行此前被 druid-rdbc → druid 的 crate 依赖禁令挡住：adapter 实现位于 druid crate
//! （`druid::core::DatabaseMetaDataProxyImpl` 与 `druid::sql::ParameterMetaData`），
//! druid-rdbc 侧测试无法触达。本测试在 druid crate 侧补齐 adapter 层取证：
//!
//! - DMD 13 行：经 `DruidPooledConnection#database_meta_data()` 拿到真实的
//!   `DatabaseMetaDataProxyImpl`（后端为真实 SQLite 内存库的 ToastyDatabaseMetaData），
//!   逐方法驱动并断言精确值/精确错误；
//! - PMD 10 行：直接驱动 druid 的生产类型 `druid::sql::ParameterMetaData`，
//!   断言精确值与越界失败路径。
//!
//! 对应 Java：`java.sql.DatabaseMetaData`、`java.sql.ParameterMetaData`（Java 8 公共方法台账）。

use druid::core::{Connection, ConnectionFactory, DruidConnectionHolder, DruidPooledConnection};
use druid::sql::ParameterMetaData;
use druid_rdbc::error::RdbcError;
use druid_rdbc::metadata::{
    DatabaseMetaData, DatabaseMetaDataInfoExt, DatabaseMetaDataLimitsExt, DatabaseMetaDataQueryExt,
    DatabaseMetaDataSqlCapabilitiesExt, ParameterMetaData as RdbcParameterMetaDataContract,
};
use druid_rdbc::types::JdbcType as RdbcType;
use druid_rdbc::wrapper::{StandardUnwrapped, Wrapper};
use druid_wrapper::toasty::ToastyConnectionFactory;
use std::any::TypeId;
use std::time::Duration;

/// 建立一个连接真实 SQLite 内存库的 pooled connection。
///
/// 与 `database_meta_data_sweep_contract_test` 同一构造路径：物理连接由
/// `ToastyConnectionFactory` 创建，再包进 canonical holder，确保
/// `database_meta_data()` 返回的是 druid 生产代理 `DatabaseMetaDataProxyImpl`。
async fn make_pooled() -> DruidPooledConnection {
    let factory = ToastyConnectionFactory::new("sqlite::memory:")
        .await
        .expect("factory");
    let physical = factory.create().await.expect("connection");
    {
        let holder =
            DruidConnectionHolder::with_standard_connection(physical, 1, Duration::ZERO, 0)
                .await
                .expect("canonical holder");
        DruidPooledConnection::with_standard_holder(
            holder,
            "metadata-family-adapter".to_owned(),
            None,
            false,
            false,
            Box::new(|_, _| false),
        )
    }
}

/// 拿到经 DruidPooledConnection 管控的真实 DatabaseMetaData 代理。
///
/// 返回值同时携带持有租约的 pooled connection：租约必须存活到测试结束，
/// 否则代理的 `ensure_open` 会以 `ConnectionDiscarded` 拒绝后续请求。
async fn make_leased_meta() -> (DruidPooledConnection, Box<dyn DatabaseMetaData>) {
    let mut pooled = make_pooled().await;
    let meta = pooled
        .database_meta_data()
        .await
        .expect("database metadata must be available");
    (pooled, meta)
}

/// 用与 druid 生产 SQL 形状一致的四个参数类型构造 ParameterMetaData。
///
/// INTEGER（有符号整型）、VARCHAR（无符号默认分支）、NUMERIC（精确小数）、
/// DATE（日期映射），覆盖 `get_parameter_*` 全部映射分支。
fn make_pmd() -> ParameterMetaData {
    ParameterMetaData::new(vec![
        RdbcType::Integer,
        RdbcType::VarChar,
        RdbcType::Numeric,
        RdbcType::Date,
    ])
}

// ---------------------------------------------------------------------------
// java.sql.DatabaseMetaData#isWrapperFor(java.lang.Class)@java.sql.Wrapper
// ---------------------------------------------------------------------------

/// adapter 层：`Wrapper::is_wrapper_for` 在 DatabaseMetaDataProxyImpl 上真实实现。
///
/// 断言：目标是 canonical `dyn DatabaseMetaData` 时返回 `true`；
/// 目标是未实现的 `dyn Connection` 时返回 `false`；`None` 目标返回
/// `InvalidArgument("wrapper target must not be null")` 精确错误。
/// 对应 Java: `java.sql.Wrapper#isWrapperFor`。
#[tokio::test]
async fn dmd_is_wrapper_for_adapter_contract() {
    let (_pooled, meta) = make_leased_meta().await;
    assert!(
        meta.is_wrapper_for(Some(TypeId::of::<dyn DatabaseMetaData>()))
            .expect("is_wrapper_for must succeed for canonical target"),
        "proxy must report itself as a canonical DatabaseMetaData wrapper"
    );
    assert!(
        !meta
            .is_wrapper_for(Some(TypeId::of::<dyn druid_rdbc::connection::Connection>()))
            .expect("is_wrapper_for must succeed for a non-wrapper target"),
        "metadata proxy must not claim the Connection canonical interface"
    );
    match meta.is_wrapper_for(None) {
        Err(RdbcError::InvalidArgument(message)) => {
            assert_eq!(
                message, "wrapper target must not be null",
                "null wrapper target must keep the exact standard message"
            );
        }
        other => panic!("is_wrapper_for(None) must be InvalidArgument, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// java.sql.DatabaseMetaData#unwrap(java.lang.Class)@java.sql.Wrapper
// ---------------------------------------------------------------------------

/// adapter 层：`Wrapper::unwrap` 在 DatabaseMetaDataProxyImpl 上真实实现。
///
/// 断言：解包到 canonical `dyn DatabaseMetaData` 返回 `StandardUnwrapped::DatabaseMetaData`
/// 视图；`None` 目标返回精确 `InvalidArgument`；未实现目标返回 SQLState 0A000 的
/// `FeatureNotSupported` 精确错误。
/// 对应 Java: `java.sql.Wrapper#unwrap`。
#[tokio::test]
async fn dmd_unwrap_adapter_contract() {
    let (_pooled, meta) = make_leased_meta().await;
    assert!(
        matches!(
            meta.unwrap(Some(TypeId::of::<dyn DatabaseMetaData>())),
            Ok(StandardUnwrapped::DatabaseMetaData(_))
        ),
        "unwrap must yield the canonical DatabaseMetaData view"
    );
    match meta.unwrap(None) {
        Err(RdbcError::InvalidArgument(message)) => {
            assert_eq!(
                message, "wrapper target must not be null",
                "null unwrap target must keep the exact standard message"
            );
        }
        other => panic!("unwrap(None) must be InvalidArgument, got {other:?}"),
    }
    match meta.unwrap(Some(TypeId::of::<dyn druid_rdbc::connection::Connection>())) {
        Err(RdbcError::SqlException(exception)) => {
            assert_eq!(
                exception.kind(),
                druid::core::SqlExceptionKind::FeatureNotSupported,
                "unwrapping to an unsupported target must be SQLFeatureNotSupportedException"
            );
            assert_eq!(
                exception.sql_state(),
                Some("0A000"),
                "feature-not-supported unwrap must keep SQLState 0A000"
            );
        }
        other => panic!("unsupported unwrap target must fail as SQL exception, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// java.sql.DatabaseMetaData#getCatalogSeparator()
// ---------------------------------------------------------------------------

/// adapter 层：`get_catalog_separator` 经 DatabaseMetaDataProxyImpl 委派真实后端。
///
/// 断言 SQLite（Toasty）后端的精确分隔符 `"."`。
/// 对应 Java: `DatabaseMetaData#getCatalogSeparator`。
#[tokio::test]
async fn dmd_get_catalog_separator_adapter_contract() {
    let (_pooled, mut meta) = make_leased_meta().await;
    assert_eq!(
        meta.get_catalog_separator()
            .await
            .expect("get_catalog_separator must be supported"),
        Some(".".to_owned()),
        "SQLite backend must report catalog separator \".\""
    );
}

// ---------------------------------------------------------------------------
// java.sql.DatabaseMetaData#getDriverVersion()
// ---------------------------------------------------------------------------

/// adapter 层：`get_driver_version` 经 DatabaseMetaDataProxyImpl 委派真实后端。
///
/// 断言 Toasty 后端没有驱动版本声明时返回精确 `None`（保留 Java null 语义）。
/// 对应 Java: `DatabaseMetaData#getDriverVersion`。
#[tokio::test]
async fn dmd_get_driver_version_adapter_contract() {
    let (_pooled, mut meta) = make_leased_meta().await;
    assert_eq!(
        meta.get_driver_version()
            .await
            .expect("get_driver_version must be supported"),
        None,
        "Toasty backend declares no driver version and must return None"
    );
}

// ---------------------------------------------------------------------------
// java.sql.DatabaseMetaData#getIdentifierQuoteString()
// ---------------------------------------------------------------------------

/// adapter 层：`get_identifier_quote_string` 经 DatabaseMetaDataProxyImpl 委派真实后端。
///
/// 断言 SQLite（非 MySQL）后端的精确引用串 `"\""`。
/// 对应 Java: `DatabaseMetaData#getIdentifierQuoteString`。
#[tokio::test]
async fn dmd_get_identifier_quote_string_adapter_contract() {
    let (_pooled, mut meta) = make_leased_meta().await;
    assert_eq!(
        meta.get_identifier_quote_string()
            .await
            .expect("get_identifier_quote_string must be supported"),
        Some("\"".to_owned()),
        "SQLite backend must quote identifiers with double quotes"
    );
}

// ---------------------------------------------------------------------------
// java.sql.DatabaseMetaData#getMaxConnections()
// ---------------------------------------------------------------------------

/// adapter 层：`get_max_connections` 经 DatabaseMetaDataProxyImpl 委派真实后端。
///
/// 断言 Toasty 后端未声明连接上限时返回精确 `0`（JDBC 0 表示 UNKNOWN/无限制）。
/// 对应 Java: `DatabaseMetaData#getMaxConnections`。
#[tokio::test]
async fn dmd_get_max_connections_adapter_contract() {
    let (_pooled, mut meta) = make_leased_meta().await;
    assert_eq!(
        meta.get_max_connections()
            .await
            .expect("get_max_connections must be supported"),
        0,
        "Toasty backend reports no max-connection claim (0)"
    );
}

// ---------------------------------------------------------------------------
// java.sql.DatabaseMetaData#getSearchStringEscape()
// ---------------------------------------------------------------------------

/// adapter 层：`get_search_string_escape` 经 DatabaseMetaDataProxyImpl 委派真实后端。
///
/// 断言 SQLite 后端的精确转义字符 `"\\"`。
/// 对应 Java: `DatabaseMetaData#getSearchStringEscape`。
#[tokio::test]
async fn dmd_get_search_string_escape_adapter_contract() {
    let (_pooled, mut meta) = make_leased_meta().await;
    assert_eq!(
        meta.get_search_string_escape()
            .await
            .expect("get_search_string_escape must be supported"),
        Some("\\".to_owned()),
        "SQLite backend must escape LIKE wildcards with backslash"
    );
}

// ---------------------------------------------------------------------------
// java.sql.DatabaseMetaData#getUserName()
// ---------------------------------------------------------------------------

/// adapter 层：`get_user_name` 经 DatabaseMetaDataProxyImpl 委派真实后端。
///
/// 断言 Toasty 后端未携带用户名时返回精确 `None`（保留 Java null 语义）。
/// 对应 Java: `DatabaseMetaData#getUserName`。
#[tokio::test]
async fn dmd_get_user_name_adapter_contract() {
    let (_pooled, mut meta) = make_leased_meta().await;
    assert_eq!(
        meta.get_user_name()
            .await
            .expect("get_user_name must be supported"),
        None,
        "Toasty backend declares no user name and must return None"
    );
}

// ---------------------------------------------------------------------------
// java.sql.DatabaseMetaData#isReadOnly()
// ---------------------------------------------------------------------------

/// adapter 层：`is_read_only` 经 DatabaseMetaDataProxyImpl 委派真实后端。
///
/// 断言以读写模式建立的 SQLite 连接返回精确 `false`。
/// 对应 Java: `DatabaseMetaData#isReadOnly`。
#[tokio::test]
async fn dmd_is_read_only_adapter_contract() {
    let (_pooled, mut meta) = make_leased_meta().await;
    assert!(
        !meta
            .is_read_only()
            .await
            .expect("is_read_only must be supported"),
        "a standard read-write SQLite connection must not be read-only"
    );
}

// ---------------------------------------------------------------------------
// java.sql.DatabaseMetaData#supportsBatchUpdates()
// ---------------------------------------------------------------------------

/// adapter 层：`supports_batch_updates` 经 DatabaseMetaDataProxyImpl 委派真实后端。
///
/// 断言 Toasty 后端对批量更新声明精确 `true`。
/// 对应 Java: `DatabaseMetaData#supportsBatchUpdates`。
#[tokio::test]
async fn dmd_supports_batch_updates_adapter_contract() {
    let (_pooled, mut meta) = make_leased_meta().await;
    assert!(
        meta.supports_batch_updates()
            .await
            .expect("supports_batch_updates must be supported"),
        "Toasty backend claims batch update support"
    );
}

// ---------------------------------------------------------------------------
// java.sql.DatabaseMetaData#supportsNamedParameters()
// ---------------------------------------------------------------------------

/// adapter 层：`supports_named_parameters` 经 DatabaseMetaDataProxyImpl 委派真实后端。
///
/// 断言 Toasty 后端对命名参数声明精确 `false`。
/// 对应 Java: `DatabaseMetaData#supportsNamedParameters`。
#[tokio::test]
async fn dmd_supports_named_parameters_adapter_contract() {
    let (_pooled, mut meta) = make_leased_meta().await;
    assert!(
        !meta
            .supports_named_parameters()
            .await
            .expect("supports_named_parameters must be supported"),
        "Toasty backend does not claim named parameter support"
    );
}

// ---------------------------------------------------------------------------
// java.sql.DatabaseMetaData#supportsSavepoints()
// ---------------------------------------------------------------------------

/// adapter 层：`supports_savepoints` 经 DatabaseMetaDataProxyImpl 委派真实后端。
///
/// 断言 Toasty 后端对保存点声明精确 `true`。
/// 对应 Java: `DatabaseMetaData#supportsSavepoints`。
#[tokio::test]
async fn dmd_supports_savepoints_adapter_contract() {
    let (_pooled, mut meta) = make_leased_meta().await;
    assert!(
        meta.supports_savepoints()
            .await
            .expect("supports_savepoints must be supported"),
        "Toasty backend claims savepoint support"
    );
}

// ---------------------------------------------------------------------------
// java.sql.DatabaseMetaData#supportsTransactionIsolationLevel(int)
// ---------------------------------------------------------------------------

/// adapter 层：`supports_transaction_isolation_level` 经 DatabaseMetaDataProxyImpl 委派真实后端。
///
/// 断言 SQLite 后端只接受 `TRANSACTION_SERIALIZABLE`（JDBC 编号 8），
/// `READ_COMMITTED`(2) 与 `REPEATABLE_READ`(4) 均精确返回 `false`。
/// 对应 Java: `DatabaseMetaData#supportsTransactionIsolationLevel`。
#[tokio::test]
async fn dmd_supports_transaction_isolation_level_adapter_contract() {
    let (_pooled, mut meta) = make_leased_meta().await;
    assert!(
        meta.supports_transaction_isolation_level(8)
            .await
            .expect("level 8 must be answerable"),
        "SQLite backend must accept TRANSACTION_SERIALIZABLE (8)"
    );
    assert!(
        !meta
            .supports_transaction_isolation_level(2)
            .await
            .expect("level 2 must be answerable"),
        "SQLite backend must reject READ_COMMITTED (2)"
    );
    assert!(
        !meta
            .supports_transaction_isolation_level(4)
            .await
            .expect("level 4 must be answerable"),
        "SQLite backend must reject REPEATABLE_READ (4)"
    );
}

// ---------------------------------------------------------------------------
// java.sql.ParameterMetaData#isWrapperFor(java.lang.Class)@java.sql.Wrapper
// ---------------------------------------------------------------------------

/// adapter 层：`is_wrapper_for` 在 druid 生产类型 `ParameterMetaData` 上真实实现。
///
/// 断言：目标是 canonical `dyn ParameterMetaData` 时返回 `true`；目标是未实现的
/// `dyn DatabaseMetaData` 时返回 `false`；`None` 目标返回精确 `InvalidArgument`。
/// 对应 Java: `java.sql.Wrapper#isWrapperFor`。
#[tokio::test]
async fn pmd_is_wrapper_for_adapter_contract() {
    let pmd = make_pmd();
    assert!(
        pmd.is_wrapper_for(Some(TypeId::of::<dyn RdbcParameterMetaDataContract>()))
            .expect("is_wrapper_for must succeed for canonical target"),
        "parameter metadata must report itself as a canonical wrapper"
    );
    assert!(
        !pmd.is_wrapper_for(Some(TypeId::of::<dyn DatabaseMetaData>()))
            .expect("is_wrapper_for must succeed for a non-wrapper target"),
        "parameter metadata must not claim the DatabaseMetaData canonical interface"
    );
    match pmd.is_wrapper_for(None) {
        Err(RdbcError::InvalidArgument(message)) => {
            assert_eq!(
                message, "wrapper target must not be null",
                "null wrapper target must keep the exact standard message"
            );
        }
        other => panic!("is_wrapper_for(None) must be InvalidArgument, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// java.sql.ParameterMetaData#unwrap(java.lang.Class)@java.sql.Wrapper
// ---------------------------------------------------------------------------

/// adapter 层：`unwrap` 在 druid 生产类型 `ParameterMetaData` 上真实实现。
///
/// 断言：解包到 canonical `dyn ParameterMetaData` 返回 `StandardUnwrapped::ParameterMetaData`
/// 视图；`None` 目标返回精确 `InvalidArgument`；未实现目标返回 SQLState 0A000 的
/// `FeatureNotSupported` 精确错误。
/// 对应 Java: `java.sql.Wrapper#unwrap`。
#[tokio::test]
async fn pmd_unwrap_adapter_contract() {
    let pmd = make_pmd();
    assert!(
        matches!(
            pmd.unwrap(Some(TypeId::of::<dyn RdbcParameterMetaDataContract>())),
            Ok(StandardUnwrapped::ParameterMetaData(_))
        ),
        "unwrap must yield the canonical ParameterMetaData view"
    );
    match pmd.unwrap(None) {
        Err(RdbcError::InvalidArgument(message)) => {
            assert_eq!(
                message, "wrapper target must not be null",
                "null unwrap target must keep the exact standard message"
            );
        }
        other => panic!("unwrap(None) must be InvalidArgument, got {other:?}"),
    }
    match pmd.unwrap(Some(TypeId::of::<dyn DatabaseMetaData>())) {
        Err(RdbcError::SqlException(exception)) => {
            assert_eq!(
                exception.kind(),
                druid::core::SqlExceptionKind::FeatureNotSupported,
                "unwrapping to an unsupported target must be SQLFeatureNotSupportedException"
            );
            assert_eq!(
                exception.sql_state(),
                Some("0A000"),
                "feature-not-supported unwrap must keep SQLState 0A000"
            );
        }
        other => panic!("unsupported unwrap target must fail as SQL exception, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// java.sql.ParameterMetaData#getParameterClassName(int)
// ---------------------------------------------------------------------------

/// adapter 层：`get_parameter_class_name` 在 druid 生产 `ParameterMetaData` 上真实实现。
///
/// 断言标准 Rust 映射的精确类名：INTEGER→`i64`、VARCHAR→`String`（默认分支）、
/// NUMERIC→`bigdecimal::BigDecimal`、DATE→`druid::sql::Date`；越界位置返回精确 `None`。
/// 对应 Java: `ParameterMetaData#getParameterClassName`。
#[tokio::test]
async fn pmd_get_parameter_class_name_adapter_contract() {
    let pmd = make_pmd();
    assert_eq!(
        pmd.get_parameter_class_name(1),
        Some("i64"),
        "INTEGER parameter must map to the Rust i64 class name"
    );
    assert_eq!(
        pmd.get_parameter_class_name(2),
        Some("String"),
        "VARCHAR parameter falls into the default String class name"
    );
    assert_eq!(
        pmd.get_parameter_class_name(3),
        Some("bigdecimal::BigDecimal"),
        "NUMERIC parameter must map to the BigDecimal class name"
    );
    assert_eq!(
        pmd.get_parameter_class_name(4),
        Some("druid::sql::Date"),
        "DATE parameter must map to the druid Date class name"
    );
    assert_eq!(
        pmd.get_parameter_class_name(5),
        None,
        "position beyond metadata width must be None"
    );
}

// ---------------------------------------------------------------------------
// java.sql.ParameterMetaData#getParameterMode(int)
// ---------------------------------------------------------------------------

/// adapter 层：`get_parameter_mode` 在 druid 生产 `ParameterMetaData` 上真实实现。
///
/// 断言普通 PreparedStatement 参数默认精确为 `ParameterMode::In`；越界返回 `None`。
/// 对应 Java: `ParameterMetaData#getParameterMode`。
#[tokio::test]
async fn pmd_get_parameter_mode_adapter_contract() {
    let pmd = make_pmd();
    assert_eq!(
        pmd.get_parameter_mode(1),
        Some(druid::sql::ParameterMode::In),
        "every prepared parameter defaults to mode In"
    );
    assert_eq!(
        pmd.get_parameter_mode(4),
        Some(druid::sql::ParameterMode::In),
        "the last declared parameter also defaults to mode In"
    );
    assert_eq!(
        pmd.get_parameter_mode(0),
        None,
        "position 0 is outside 1-based metadata width"
    );
    assert_eq!(
        pmd.get_parameter_mode(5),
        None,
        "position beyond metadata width must be None"
    );
}

// ---------------------------------------------------------------------------
// java.sql.ParameterMetaData#getParameterType(int)
// ---------------------------------------------------------------------------

/// adapter 层：`get_parameter_type` 在 druid 生产 `ParameterMetaData` 上真实实现。
///
/// 断言 `java.sql.Types` 编号精确值：INTEGER→4、VARCHAR→12、NUMERIC→2、DATE→91；
/// 越界位置返回精确 `None`。
/// 对应 Java: `ParameterMetaData#getParameterType`。
#[tokio::test]
async fn pmd_get_parameter_type_adapter_contract() {
    let pmd = make_pmd();
    assert_eq!(
        pmd.get_parameter_type(1),
        Some(4),
        "INTEGER parameter must report java.sql.Types.INTEGER (4)"
    );
    assert_eq!(
        pmd.get_parameter_type(2),
        Some(12),
        "VARCHAR parameter must report java.sql.Types.VARCHAR (12)"
    );
    assert_eq!(
        pmd.get_parameter_type(3),
        Some(2),
        "NUMERIC parameter must report java.sql.Types.NUMERIC (2)"
    );
    assert_eq!(
        pmd.get_parameter_type(4),
        Some(91),
        "DATE parameter must report java.sql.Types.DATE (91)"
    );
    assert_eq!(
        pmd.get_parameter_type(5),
        None,
        "position beyond metadata width must be None"
    );
}

// ---------------------------------------------------------------------------
// java.sql.ParameterMetaData#getParameterTypeName(int)
// ---------------------------------------------------------------------------

/// adapter 层：`get_parameter_type_name` 在 druid 生产 `ParameterMetaData` 上真实实现。
///
/// 断言 SQL 类型名的精确拼写：`INTEGER`/`VARCHAR`/`NUMERIC`/`DATE`；越界返回 `None`。
/// 对应 Java: `ParameterMetaData#getParameterTypeName`。
#[tokio::test]
async fn pmd_get_parameter_type_name_adapter_contract() {
    let pmd = make_pmd();
    assert_eq!(pmd.get_parameter_type_name(1), Some("INTEGER"));
    assert_eq!(pmd.get_parameter_type_name(2), Some("VARCHAR"));
    assert_eq!(pmd.get_parameter_type_name(3), Some("NUMERIC"));
    assert_eq!(pmd.get_parameter_type_name(4), Some("DATE"));
    assert_eq!(
        pmd.get_parameter_type_name(5),
        None,
        "position beyond metadata width must be None"
    );
}

// ---------------------------------------------------------------------------
// java.sql.ParameterMetaData#getPrecision(int)
// ---------------------------------------------------------------------------

/// adapter 层：`get_precision` 在 druid 生产 `ParameterMetaData` 上真实实现。
///
/// 断言 RDBC 约定下的未知精度为精确 `Some(0)`；越界位置返回精确 `None`。
/// 对应 Java: `ParameterMetaData#getPrecision`。
#[tokio::test]
async fn pmd_get_precision_adapter_contract() {
    let pmd = make_pmd();
    assert_eq!(
        pmd.get_precision(1),
        Some(0),
        "RDBC metadata convention reports unknown precision as 0"
    );
    assert_eq!(
        pmd.get_precision(3),
        Some(0),
        "NUMERIC parameter precision is likewise unknown (0)"
    );
    assert_eq!(
        pmd.get_precision(5),
        None,
        "position beyond metadata width must be None"
    );
}

// ---------------------------------------------------------------------------
// java.sql.ParameterMetaData#getScale(int)
// ---------------------------------------------------------------------------

/// adapter 层：`get_scale` 在 druid 生产 `ParameterMetaData` 上真实实现。
///
/// 断言驱动未提供刻度细节时的精确 `Some(0)`；越界位置返回精确 `None`。
/// 对应 Java: `ParameterMetaData#getScale`。
#[tokio::test]
async fn pmd_get_scale_adapter_contract() {
    let pmd = make_pmd();
    assert_eq!(
        pmd.get_scale(1),
        Some(0),
        "driver supplies no scale detail; convention reports 0"
    );
    assert_eq!(
        pmd.get_scale(4),
        Some(0),
        "DATE parameter scale is likewise 0"
    );
    assert_eq!(
        pmd.get_scale(5),
        None,
        "position beyond metadata width must be None"
    );
}

// ---------------------------------------------------------------------------
// java.sql.ParameterMetaData#isNullable(int)
// ---------------------------------------------------------------------------

/// adapter 层：`nullable` 在 druid 生产 `ParameterMetaData` 上真实实现。
///
/// 断言驱动未提供可空性细节时的精确 `ParameterNullability::Unknown`；
/// 越界位置返回精确 `None`。
/// 对应 Java: `ParameterMetaData#isNullable`。
#[tokio::test]
async fn pmd_nullable_adapter_contract() {
    let pmd = make_pmd();
    assert_eq!(
        pmd.nullable(1),
        Some(druid::sql::ParameterNullability::Unknown),
        "driver supplied no nullability detail; must report Unknown"
    );
    assert_eq!(
        pmd.nullable(2),
        Some(druid::sql::ParameterNullability::Unknown),
        "VARCHAR parameter nullability is likewise Unknown"
    );
    assert_eq!(
        pmd.nullable(0),
        None,
        "position 0 is outside 1-based metadata width"
    );
    assert_eq!(
        pmd.nullable(5),
        None,
        "position beyond metadata width must be None"
    );
}

// ---------------------------------------------------------------------------
// java.sql.ParameterMetaData#isSigned(int)
// ---------------------------------------------------------------------------

/// adapter 层：`is_signed` 在 druid 生产 `ParameterMetaData` 上真实实现。
///
/// 断言精确符号性：INTEGER/NUMERIC→`true`，VARCHAR/DATE→`false`；越界返回 `None`。
/// 对应 Java: `ParameterMetaData#isSigned`。
#[tokio::test]
async fn pmd_is_signed_adapter_contract() {
    let pmd = make_pmd();
    assert_eq!(
        pmd.is_signed(1),
        Some(true),
        "INTEGER parameter must be signed"
    );
    assert_eq!(
        pmd.is_signed(3),
        Some(true),
        "NUMERIC parameter must be signed"
    );
    assert_eq!(
        pmd.is_signed(2),
        Some(false),
        "VARCHAR parameter must not be signed"
    );
    assert_eq!(
        pmd.is_signed(4),
        Some(false),
        "DATE parameter must not be signed"
    );
    assert_eq!(
        pmd.is_signed(5),
        None,
        "position beyond metadata width must be None"
    );
}
