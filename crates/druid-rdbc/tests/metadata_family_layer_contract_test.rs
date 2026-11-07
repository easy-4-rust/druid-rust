//! `java.sql.DatabaseMetaData` / `java.sql.ResultSetMetaData` / `java.sql.ParameterMetaData`
//! 三个元数据家族的 **分层证据** 契约测试。
//!
//! 对应 Java：`java.sql.DatabaseMetaData`、`java.sql.ResultSetMetaData`、
//! `java.sql.ParameterMetaData`（Java 8 公共方法台账
//! `docs/verification/rdbc-first/java8-method-evidence.tsv`）。
//!
//! # 分层语义
//!
//! - **logical_proxy**：Java 接口方法由 RDBC **canonical trait**
//!   （`druid_rdbc::metadata::DatabaseMetaData` / `ResultSetMetaData` / `ParameterMetaData`
//!   及其 `DatabaseMetaData*Ext` 扩展 trait、`druid_rdbc::wrapper::Wrapper`）暴露，
//!   并且测试真的通过该 canonical 入口（trait object）驱动并断言了该方法。
//! - **adapter**：该方法在 **生产具体实现** 上真的被实现，并且测试直接驱动这个具体实现
//!   （不是 trait 表面，也不是只存在于本测试文件里的桩）。
//!
//! # 为什么本文件只覆盖部分 adapter 层
//!
//! 本测试文件位于隔离契约 crate `druid-rdbc` 的 `tests/` 目录。`druid-rdbc` 按设计不得依赖
//! `druid`（`scripts/verify_rdbc_dependency_boundary.py` 把 `druid`、`druid-wrapper`、
//! `sqlx`、`toasty` 等列为 forbidden 依赖），因此本测试目标 **无法驱动** druid 侧的
//! `druid::core::DatabaseMetaDataProxyImpl` 与 `druid::sql::ParameterMetaData`。
//! `druid-rdbc` 自身也没有 `DatabaseMetaData` / `ParameterMetaData` 的生产具体实现，
//! 所以这两个家族的 adapter 层在本文件里保持 UNASSESSED，不做伪造 PASS。
//! `ResultSetMetaData` 家族在 `druid-rdbc` 内有生产具体实现
//! （`druid_rdbc::metadata::ResultSetMetaDataSnapshot`，同时也是 `druid::sql::ResultSetMetaData`
//! 重导出的类型；以及 `druid_rdbc::extensions::RowSetMetaDataBuffer`），
//! 因此该家族的 adapter 层证据由这两个具体实现承载。

use druid_rdbc::error::{RdbcError, RdbcErrorKind};
use druid_rdbc::extensions::{RowSetMetaData, RowSetMetaDataBuffer};
use druid_rdbc::metadata::{
    ColumnDescriptor, ColumnNullability, DatabaseMetaData, DatabaseMetaDataArgument,
    DatabaseMetaDataInfoExt, DatabaseMetaDataLimitsExt, DatabaseMetaDataOperation,
    DatabaseMetaDataQueryExt, DatabaseMetaDataRequest, DatabaseMetaDataSqlCapabilitiesExt,
    ParameterDescriptor, ParameterMetaData, ParameterMode, ParameterNullability,
    ResultSetColumnType, ResultSetMetaData, ResultSetMetaDataSnapshot,
};
use druid_rdbc::result_set::ColumnIndex;
use druid_rdbc::statement::ParameterIndex;
use druid_rdbc::wrapper::{StandardUnwrapped, Wrapper};
use std::any::TypeId;

/// Java `java.sql.Connection#TRANSACTION_SERIALIZABLE` 常量。
const TRANSACTION_SERIALIZABLE: i32 = 8;

/// Java `java.sql.Connection#TRANSACTION_READ_COMMITTED` 常量。
const TRANSACTION_READ_COMMITTED: i32 = 2;

/// Java `java.sql.Types#VARCHAR` 常量。
const JDBC_TYPE_VARCHAR: i32 = 12;

/// 构造 1-based 列下标；0 非法，因此只覆盖有效列。
fn col(index: usize) -> ColumnIndex {
    ColumnIndex::new(index).expect("1-based column index")
}

/// 构造 1-based 参数下标；0 非法，因此只覆盖有效参数。
fn param(index: usize) -> ParameterIndex {
    ParameterIndex::new(index).expect("1-based parameter index")
}

/// canonical 层的 `DatabaseMetaData` 响应器。
///
/// 它实现 canonical trait 的三个 typed 入口（`metadata_string` / `metadata_integer` /
/// `metadata_boolean`），把 canonical 请求映射成 Java 语义取值，并记录收到的请求，
/// 以便断言 “Java 方法 → canonical typed 请求 → canonical 响应” 的完整代理链路。
#[derive(Debug, Default)]
struct CanonicalDatabaseMetaData {
    /// 已接收的 canonical 请求序列。
    requests: Vec<DatabaseMetaDataRequest>,
}

impl CanonicalDatabaseMetaData {
    /// 返回已记录的 canonical 请求序列。
    fn requests(&self) -> &[DatabaseMetaDataRequest] {
        &self.requests
    }
}

#[async_trait::async_trait]
impl DatabaseMetaData for CanonicalDatabaseMetaData {
    async fn metadata_boolean(
        &mut self,
        request: DatabaseMetaDataRequest,
    ) -> Result<bool, RdbcError> {
        self.requests.push(request.clone());
        match request.operation() {
            DatabaseMetaDataOperation::IsReadOnly => Ok(false),
            DatabaseMetaDataOperation::SupportsTransactions => Ok(true),
            DatabaseMetaDataOperation::SupportsTransactionIsolationLevel => {
                match request.arguments() {
                    [DatabaseMetaDataArgument::Integer(level)] => {
                        Ok(*level == TRANSACTION_SERIALIZABLE)
                    }
                    _ => Err(RdbcError::InvalidArgument(
                        "supports_transaction_isolation_level requires one integer argument"
                            .to_owned(),
                    )),
                }
            }
            DatabaseMetaDataOperation::SupportsBatchUpdates => Ok(true),
            DatabaseMetaDataOperation::SupportsSavepoints => Ok(true),
            DatabaseMetaDataOperation::SupportsNamedParameters => Ok(false),
            other => Err(RdbcError::UnsupportedOperation {
                operation: other.as_str(),
            }),
        }
    }

    async fn metadata_string(
        &mut self,
        request: DatabaseMetaDataRequest,
    ) -> Result<Option<String>, RdbcError> {
        self.requests.push(request.clone());
        match request.operation() {
            DatabaseMetaDataOperation::GetUrl => Ok(Some("sqlite::memory:".to_owned())),
            DatabaseMetaDataOperation::GetUserName => Ok(None),
            DatabaseMetaDataOperation::GetDriverName => Ok(Some("druid-rdbc".to_owned())),
            DatabaseMetaDataOperation::GetDriverVersion => Ok(None),
            DatabaseMetaDataOperation::GetDatabaseProductName => Ok(Some("SQLite".to_owned())),
            DatabaseMetaDataOperation::GetIdentifierQuoteString => Ok(Some("\"".to_owned())),
            DatabaseMetaDataOperation::GetSearchStringEscape => Ok(Some("\\".to_owned())),
            DatabaseMetaDataOperation::GetCatalogSeparator => Ok(Some(".".to_owned())),
            other => Err(RdbcError::UnsupportedOperation {
                operation: other.as_str(),
            }),
        }
    }

    async fn metadata_integer(
        &mut self,
        request: DatabaseMetaDataRequest,
    ) -> Result<i32, RdbcError> {
        self.requests.push(request.clone());
        match request.operation() {
            DatabaseMetaDataOperation::GetMaxConnections => Ok(0),
            other => Err(RdbcError::UnsupportedOperation {
                operation: other.as_str(),
            }),
        }
    }
}

druid_rdbc::impl_standard_wrapper!(CanonicalDatabaseMetaData => DatabaseMetaData);

/// canonical 层的 `ParameterMetaData` 响应器。
///
/// 它实现 canonical trait 的 `parameter_count` 与 `parameter`，
/// 返回带类型名、参数模式与可空性的 `ParameterDescriptor` 快照。
#[derive(Debug, Default)]
struct CanonicalParameterMetaData {
    /// 参数类型名，按 1-based 顺序。
    type_names: Vec<&'static str>,
}

impl CanonicalParameterMetaData {
    /// 构造一个含两个参数的 canonical 参数元数据。
    fn with_two_parameters() -> Self {
        Self {
            type_names: vec!["INTEGER", "VARCHAR"],
        }
    }
}

impl ParameterMetaData for CanonicalParameterMetaData {
    fn parameter_count(&self) -> usize {
        self.type_names.len()
    }

    fn parameter(&self, parameter_index: ParameterIndex) -> Result<ParameterDescriptor, RdbcError> {
        let position = parameter_index.get();
        let type_name = self.type_names.get(position - 1).ok_or_else(|| {
            RdbcError::InvalidArgument(format!("parameter index {position} exceeds metadata width"))
        })?;
        Ok(ParameterDescriptor::new(
            *type_name,
            ParameterMode::In,
            ParameterNullability::Unknown,
        ))
    }
}

druid_rdbc::impl_standard_wrapper!(CanonicalParameterMetaData => ParameterMetaData);

/// 构造一个带完整列属性的列描述符。
fn rich_column_descriptor() -> ColumnDescriptor {
    ColumnDescriptor::new("amount_alias", "DECIMAL", ColumnNullability::Nullable)
        .with_driver_type("amount", ResultSetColumnType::Decimal)
        .with_dimensions(19, 4, 24)
        .with_origin("main", "app", "invoice")
        .with_flags(true, false, true, true, true)
        .with_writability(false, true, true)
        .with_class_name("com.example.Money")
}

/// 构造一个带完整列属性的 `ResultSetMetaDataSnapshot` 生产具体实现。
fn rich_metadata_snapshot() -> ResultSetMetaDataSnapshot {
    ResultSetMetaDataSnapshot::new(vec![rich_column_descriptor()])
}

/// 构造一个通过 `RowSetMetaData` setter 写入完整列属性的 `RowSetMetaDataBuffer` 生产具体实现。
fn rich_row_set_metadata_buffer() -> RowSetMetaDataBuffer {
    let mut buffer = RowSetMetaDataBuffer::new();
    buffer.set_column_count(1).expect("column count");
    buffer
        .set_column_label(col(1), Some("amount_alias".to_owned()))
        .expect("label");
    buffer
        .set_column_name(col(1), Some("amount".to_owned()))
        .expect("name");
    buffer
        .set_column_type(col(1), JDBC_TYPE_VARCHAR)
        .expect("type");
    buffer
        .set_column_type_name(col(1), Some("VARCHAR".to_owned()))
        .expect("type name");
    buffer.set_nullable(col(1), 1).expect("nullable");
    buffer
        .set_auto_increment(col(1), true)
        .expect("auto increment");
    buffer
        .set_case_sensitive(col(1), false)
        .expect("case sensitive");
    buffer.set_searchable(col(1), true).expect("searchable");
    buffer.set_currency(col(1), true).expect("currency");
    buffer.set_signed(col(1), true).expect("signed");
    buffer
        .set_column_display_size(col(1), 24)
        .expect("display size");
    buffer.set_precision(col(1), 19).expect("precision");
    buffer.set_scale(col(1), 4).expect("scale");
    buffer
        .set_schema_name(col(1), Some("app".to_owned()))
        .expect("schema");
    buffer
        .set_table_name(col(1), Some("invoice".to_owned()))
        .expect("table");
    buffer
        .set_catalog_name(col(1), Some("main".to_owned()))
        .expect("catalog");
    buffer
}

/// `DatabaseMetaData` 的 canonical 代理层：标识符引用符、LIKE 转义符、catalog 分隔符与用户名。
///
/// 对应 Java：`java.sql.DatabaseMetaData#getIdentifierQuoteString()`、
/// `getSearchStringEscape()`、`getCatalogSeparator()`、`getUserName()`。
#[tokio::test]
async fn database_meta_data_canonical_proxy_exposes_identifier_and_connection_metadata() {
    let mut metadata = CanonicalDatabaseMetaData::default();

    {
        // 通过 canonical trait object 驱动 Java 接口方法。
        let view: &mut dyn DatabaseMetaData = &mut metadata;

        // getIdentifierQuoteString()：双引号标识符引用符。
        assert_eq!(
            view.get_identifier_quote_string()
                .await
                .expect("quote string"),
            Some("\"".to_owned())
        );
        // getSearchStringEscape()：反斜杠 LIKE 转义符。
        assert_eq!(
            view.get_search_string_escape()
                .await
                .expect("escape string"),
            Some("\\".to_owned())
        );
        // getCatalogSeparator()：catalog 与 schema 之间的分隔符。
        assert_eq!(
            view.get_catalog_separator().await.expect("separator"),
            Some(".".to_owned())
        );
        // getUserName()：驱动未暴露用户名时返回 SQL NULL（None），不返回空串。
        assert_eq!(view.get_user_name().await.expect("user name"), None);
    }

    // canonical 代理链路的请求路由：每个 Java 方法都映射到唯一 typed operation。
    let operations: Vec<DatabaseMetaDataOperation> = metadata
        .requests()
        .iter()
        .map(DatabaseMetaDataRequest::operation)
        .collect();
    assert_eq!(
        operations,
        vec![
            DatabaseMetaDataOperation::GetIdentifierQuoteString,
            DatabaseMetaDataOperation::GetSearchStringEscape,
            DatabaseMetaDataOperation::GetCatalogSeparator,
            DatabaseMetaDataOperation::GetUserName,
        ]
    );
}

/// `DatabaseMetaData` 的 canonical 代理层：驱动版本、只读标志与最大连接数。
///
/// 对应 Java：`java.sql.DatabaseMetaData#getDriverVersion()`、
/// `isReadOnly()`、`getMaxConnections()`。
#[tokio::test]
async fn database_meta_data_canonical_proxy_exposes_driver_version_and_limits() {
    let mut metadata = CanonicalDatabaseMetaData::default();

    {
        let view: &mut dyn DatabaseMetaData = &mut metadata;

        // getDriverVersion()：驱动未暴露版本时返回 SQL NULL（None）。
        assert_eq!(
            view.get_driver_version().await.expect("driver version"),
            None
        );
        // isReadOnly()：默认连接不是只读连接。
        assert!(!view.is_read_only().await.expect("read only"));
        // getMaxConnections()：0 表示不限制并发连接数。
        assert_eq!(
            view.get_max_connections().await.expect("max connections"),
            0
        );
    }

    let operations: Vec<DatabaseMetaDataOperation> = metadata
        .requests()
        .iter()
        .map(DatabaseMetaDataRequest::operation)
        .collect();
    assert_eq!(
        operations,
        vec![
            DatabaseMetaDataOperation::GetDriverVersion,
            DatabaseMetaDataOperation::IsReadOnly,
            DatabaseMetaDataOperation::GetMaxConnections,
        ]
    );
}

/// `DatabaseMetaData` 的 canonical 代理层：事务与批处理能力声明。
///
/// 对应 Java：`java.sql.DatabaseMetaData#supportsTransactions()`、
/// `supportsTransactionIsolationLevel(int)`、`supportsBatchUpdates()`、
/// `supportsSavepoints()`、`supportsNamedParameters()`。
#[tokio::test]
async fn database_meta_data_canonical_proxy_exposes_transaction_and_batch_capabilities() {
    let mut metadata = CanonicalDatabaseMetaData::default();

    {
        let view: &mut dyn DatabaseMetaData = &mut metadata;

        // supportsTransactions()：驱动支持事务。
        assert!(view.supports_transactions().await.expect("transactions"));
        // supportsTransactionIsolationLevel(int)：SERIALIZABLE 受支持，READ_COMMITTED 不受支持。
        assert!(view
            .supports_transaction_isolation_level(TRANSACTION_SERIALIZABLE)
            .await
            .expect("serializable"));
        assert!(!view
            .supports_transaction_isolation_level(TRANSACTION_READ_COMMITTED)
            .await
            .expect("read committed"));
        // supportsBatchUpdates()：驱动支持批处理更新。
        assert!(view.supports_batch_updates().await.expect("batch updates"));
        // supportsSavepoints()：驱动支持 savepoint。
        assert!(view.supports_savepoints().await.expect("savepoints"));
        // supportsNamedParameters()：驱动不支持命名参数。
        assert!(!view
            .supports_named_parameters()
            .await
            .expect("named parameters"));
    }

    // 隔离级别参数必须以 Integer 原样传到 canonical 请求里。
    let isolation_request = metadata
        .requests()
        .iter()
        .find(|request| {
            request.operation() == DatabaseMetaDataOperation::SupportsTransactionIsolationLevel
        })
        .expect("isolation level request");
    assert_eq!(
        isolation_request.arguments(),
        [DatabaseMetaDataArgument::Integer(TRANSACTION_SERIALIZABLE)]
    );
    assert_eq!(
        isolation_request.operation().as_str(),
        "supports_transaction_isolation_level"
    );
}

/// `DatabaseMetaData` 的 canonical `Wrapper` 身份：`isWrapperFor` 与 `unwrap`。
///
/// 对应 Java：`java.sql.DatabaseMetaData#isWrapperFor(java.lang.Class)`、
/// `unwrap(java.lang.Class)`（继承自 `java.sql.Wrapper`）。
#[tokio::test]
async fn database_meta_data_wrapper_identity_round_trips_through_canonical_view() {
    let metadata = CanonicalDatabaseMetaData::default();
    let view: &dyn Wrapper = &metadata;

    // isWrapperFor(Class)：目标是 canonical DatabaseMetaData 接口时返回 true。
    assert!(view
        .is_wrapper_for(Some(TypeId::of::<dyn DatabaseMetaData>()))
        .expect("is wrapper for"));
    // isWrapperFor(Class)：目标是 Wrapper 自身时同样返回 true。
    assert!(view
        .is_wrapper_for(Some(TypeId::of::<dyn Wrapper>()))
        .expect("is wrapper for wrapper"));
    // isWrapperFor(Class)：无关目标返回 false，而不是错误。
    assert!(!view
        .is_wrapper_for(Some(TypeId::of::<dyn ParameterMetaData>()))
        .expect("is wrapper for unrelated"));
    // isWrapperFor(null)：Java 允许 null 目标并返回 false，这里映射为参数错误。
    assert_eq!(
        view.is_wrapper_for(None).expect_err("null target").kind(),
        RdbcErrorKind::InvalidArgument
    );

    // unwrap(Class)：解包到同一 canonical DatabaseMetaData 视图。
    let unwrapped = view
        .unwrap(Some(TypeId::of::<dyn DatabaseMetaData>()))
        .expect("unwrap");
    assert!(matches!(unwrapped, StandardUnwrapped::DatabaseMetaData(_)));
    // unwrap(Class)：无关目标返回 0A000 语义的不支持错误。
    assert_eq!(
        view.unwrap(Some(TypeId::of::<dyn ParameterMetaData>()))
            .expect_err("unrelated target")
            .kind(),
        RdbcErrorKind::SqlFeatureNotSupported
    );
    // unwrap(null)：null 目标映射为参数错误。
    assert_eq!(
        view.unwrap(None).expect_err("null target").kind(),
        RdbcErrorKind::InvalidArgument
    );
}

/// `ResultSetMetaData` 的 canonical 代理层：列计数与列名/标签。
///
/// 对应 Java：`java.sql.ResultSetMetaData#getColumnCount()`、
/// `getColumnLabel(int)`、`getColumnName(int)`。
#[test]
fn result_set_meta_data_canonical_trait_exposes_column_count_and_names() {
    let snapshot = rich_metadata_snapshot();
    let view: &dyn ResultSetMetaData = &snapshot;

    // getColumnCount()：快照的列数量。
    assert_eq!(view.column_count(), 1);
    // getColumnLabel(int)：列标签与列名可以不同。
    assert_eq!(view.column_label(col(1)).expect("label"), "amount_alias");
    // getColumnName(int)：驱动列名。
    assert_eq!(view.column_name(col(1)).expect("name"), "amount");
}

/// `ResultSetMetaData` 的 canonical 代理层：列类型与类型名。
///
/// 对应 Java：`java.sql.ResultSetMetaData#getColumnType(int)`、
/// `getColumnTypeName(int)`、`getColumnClassName(int)`。
#[test]
fn result_set_meta_data_canonical_trait_exposes_column_types() {
    let snapshot = rich_metadata_snapshot();
    let view: &dyn ResultSetMetaData = &snapshot;

    // getColumnType(int)：列的 typed 类型族。
    assert_eq!(
        view.column_type(col(1)).expect("column type"),
        ResultSetColumnType::Decimal
    );
    // getColumnTypeName(int)：驱动 SQL 类型名。
    assert_eq!(view.column_type_name(col(1)).expect("type name"), "DECIMAL");
    // getColumnClassName(int)：驱动上报的列类名。
    assert_eq!(
        view.column_class_name(col(1)).expect("class name"),
        "com.example.Money"
    );
}

/// `ResultSetMetaData` 的 canonical 代理层：维度与来源。
///
/// 对应 Java：`java.sql.ResultSetMetaData#getColumnDisplaySize(int)`、
/// `getPrecision(int)`、`getScale(int)`、`getSchemaName(int)`、
/// `getTableName(int)`、`getCatalogName(int)`。
#[test]
fn result_set_meta_data_canonical_trait_exposes_dimensions_and_origin() {
    let snapshot = rich_metadata_snapshot();
    let view: &dyn ResultSetMetaData = &snapshot;

    // getColumnDisplaySize(int)：列显示宽度。
    assert_eq!(view.column_display_size(col(1)).expect("display size"), 24);
    // getPrecision(int)：数值精度。
    assert_eq!(view.precision(col(1)).expect("precision"), 19);
    // getScale(int)：数值小数位。
    assert_eq!(view.scale(col(1)).expect("scale"), 4);
    // getSchemaName(int)：列来源 schema。
    assert_eq!(view.schema_name(col(1)).expect("schema"), "app");
    // getTableName(int)：列来源表。
    assert_eq!(view.table_name(col(1)).expect("table"), "invoice");
    // getCatalogName(int)：列来源 catalog。
    assert_eq!(view.catalog_name(col(1)).expect("catalog"), "main");
}

/// `ResultSetMetaData` 的 canonical 代理层：列布尔属性。
///
/// 对应 Java：`java.sql.ResultSetMetaData#isAutoIncrement(int)`、
/// `isCaseSensitive(int)`、`isSearchable(int)`、`isCurrency(int)`、
/// `isSigned(int)`、`isNullable(int)`。
#[test]
fn result_set_meta_data_canonical_trait_exposes_column_flags() {
    let snapshot = rich_metadata_snapshot();
    let view: &dyn ResultSetMetaData = &snapshot;

    // isAutoIncrement(int)：自增列。
    assert!(view.is_auto_increment(col(1)).expect("auto increment"));
    // isCaseSensitive(int)：标识符大小写敏感。
    assert!(!view.is_case_sensitive(col(1)).expect("case sensitive"));
    // isSearchable(int)：可用于 WHERE 条件。
    assert!(view.is_searchable(col(1)).expect("searchable"));
    // isCurrency(int)：货币列。
    assert!(view.is_currency(col(1)).expect("currency"));
    // isSigned(int)：有符号数值列。
    assert!(view.is_signed(col(1)).expect("signed"));
    // isNullable(int)：允许 SQL NULL。
    assert_eq!(
        view.nullability(col(1)).expect("nullability"),
        ColumnNullability::Nullable
    );
}

/// `ResultSetMetaData` 的 canonical 代理层：可写性与越界保护。
///
/// 对应 Java：`java.sql.ResultSetMetaData#isReadOnly(int)`、
/// `isWritable(int)`、`isDefinitelyWritable(int)`。
#[test]
fn result_set_meta_data_canonical_trait_exposes_writability_and_bounds() {
    let snapshot = rich_metadata_snapshot();
    let view: &dyn ResultSetMetaData = &snapshot;

    // isReadOnly(int)：列可写，因此不是只读列。
    assert!(!view.is_read_only(col(1)).expect("read only"));
    // isWritable(int)：列可写。
    assert!(view.is_writable(col(1)).expect("writable"));
    // isDefinitelyWritable(int)：列确定可写。
    assert!(view
        .is_definitely_writable(col(1))
        .expect("definitely writable"));

    // 越界列号必须返回错误，而不是伪造属性。
    assert_eq!(
        view.is_read_only(col(2)).expect_err("out of range").kind(),
        RdbcErrorKind::InvalidArgument
    );
}

/// `ResultSetMetaData` 的 canonical `Wrapper` 身份：`isWrapperFor` 与 `unwrap`。
///
/// 对应 Java：`java.sql.ResultSetMetaData#isWrapperFor(java.lang.Class)`、
/// `unwrap(java.lang.Class)`（继承自 `java.sql.Wrapper`）。
#[test]
fn result_set_meta_data_wrapper_identity_round_trips_through_canonical_view() {
    let snapshot = rich_metadata_snapshot();
    let view: &dyn Wrapper = &snapshot;

    // isWrapperFor(Class)：目标是 canonical ResultSetMetaData 接口时返回 true。
    assert!(view
        .is_wrapper_for(Some(TypeId::of::<dyn ResultSetMetaData>()))
        .expect("is wrapper for"));
    // isWrapperFor(Class)：无关目标返回 false。
    assert!(!view
        .is_wrapper_for(Some(TypeId::of::<dyn ParameterMetaData>()))
        .expect("is wrapper for unrelated"));

    // unwrap(Class)：解包到同一 canonical ResultSetMetaData 视图，且列数保持不变。
    let unwrapped = view
        .unwrap(Some(TypeId::of::<dyn ResultSetMetaData>()))
        .expect("unwrap");
    match unwrapped {
        StandardUnwrapped::ResultSetMetaData(meta_data) => {
            assert_eq!(meta_data.column_count(), 1);
        }
        other => panic!("unexpected canonical view: {other:?}"),
    }
}

/// `ResultSetMetaData` 的 adapter 层：生产具体实现 `ResultSetMetaDataSnapshot` 的列属性。
///
/// 对应 Java：`java.sql.ResultSetMetaData` 的全部列属性 getter。
/// `ResultSetMetaDataSnapshot` 是 `druid-rdbc` 的生产具体实现，也是
/// `druid::sql::ResultSetMetaData` 重导出的类型。
#[test]
fn result_set_meta_data_snapshot_backend_reports_every_column_accessor() {
    let snapshot = rich_metadata_snapshot();

    // getColumnCount()。
    assert_eq!(snapshot.column_count(), 1);
    // getColumnLabel(int) / getColumnName(int)。
    assert_eq!(
        snapshot.column_label(col(1)).expect("label"),
        "amount_alias"
    );
    assert_eq!(snapshot.column_name(col(1)).expect("name"), "amount");
    // getColumnType(int) / getColumnTypeName(int) / getColumnClassName(int)。
    assert_eq!(
        snapshot.column_type(col(1)).expect("column type"),
        ResultSetColumnType::Decimal
    );
    assert_eq!(
        snapshot.column_type_name(col(1)).expect("type name"),
        "DECIMAL"
    );
    assert_eq!(
        snapshot.column_class_name(col(1)).expect("class name"),
        "com.example.Money"
    );
    // getColumnDisplaySize(int) / getPrecision(int) / getScale(int)。
    assert_eq!(
        snapshot.column_display_size(col(1)).expect("display size"),
        24
    );
    assert_eq!(snapshot.precision(col(1)).expect("precision"), 19);
    assert_eq!(snapshot.scale(col(1)).expect("scale"), 4);
    // getSchemaName(int) / getTableName(int) / getCatalogName(int)。
    assert_eq!(snapshot.schema_name(col(1)).expect("schema"), "app");
    assert_eq!(snapshot.table_name(col(1)).expect("table"), "invoice");
    assert_eq!(snapshot.catalog_name(col(1)).expect("catalog"), "main");
    // isAutoIncrement(int) / isCaseSensitive(int) / isSearchable(int)。
    assert!(snapshot.is_auto_increment(col(1)).expect("auto increment"));
    assert!(!snapshot.is_case_sensitive(col(1)).expect("case sensitive"));
    assert!(snapshot.is_searchable(col(1)).expect("searchable"));
    // isCurrency(int) / isSigned(int) / isNullable(int)。
    assert!(snapshot.is_currency(col(1)).expect("currency"));
    assert!(snapshot.is_signed(col(1)).expect("signed"));
    assert_eq!(
        snapshot.nullability(col(1)).expect("nullability"),
        ColumnNullability::Nullable
    );
    // isReadOnly(int) / isWritable(int) / isDefinitelyWritable(int)。
    assert!(!snapshot.is_read_only(col(1)).expect("read only"));
    assert!(snapshot.is_writable(col(1)).expect("writable"));
    assert!(snapshot
        .is_definitely_writable(col(1))
        .expect("definitely writable"));
}

/// `ResultSetMetaData` 的 adapter 层：生产具体实现 `RowSetMetaDataBuffer` 的列属性。
///
/// 对应 Java：`java.sql.ResultSetMetaData` 的全部列属性 getter。
/// `RowSetMetaDataBuffer` 是 `druid-rdbc` 的生产具体实现，其列属性经
/// `javax.sql.RowSetMetaData` setter 写入后由标准快照读出。
#[test]
fn result_set_meta_data_row_set_buffer_backend_reports_every_column_accessor() {
    let buffer = rich_row_set_metadata_buffer();

    // getColumnCount()。
    assert_eq!(buffer.column_count(), 1);
    // getColumnLabel(int) / getColumnName(int)。
    assert_eq!(buffer.column_label(col(1)).expect("label"), "amount_alias");
    assert_eq!(buffer.column_name(col(1)).expect("name"), "amount");
    // getColumnType(int) / getColumnTypeName(int) / getColumnClassName(int)。
    assert_eq!(
        buffer.column_type(col(1)).expect("column type"),
        ResultSetColumnType::Jdbc(JDBC_TYPE_VARCHAR)
    );
    assert_eq!(
        buffer.column_type_name(col(1)).expect("type name"),
        "VARCHAR"
    );
    assert_eq!(
        buffer.column_class_name(col(1)).expect("class name"),
        "java.lang.Object"
    );
    // getColumnDisplaySize(int) / getPrecision(int) / getScale(int)。
    assert_eq!(
        buffer.column_display_size(col(1)).expect("display size"),
        24
    );
    assert_eq!(buffer.precision(col(1)).expect("precision"), 19);
    assert_eq!(buffer.scale(col(1)).expect("scale"), 4);
    // getSchemaName(int) / getTableName(int) / getCatalogName(int)。
    assert_eq!(buffer.schema_name(col(1)).expect("schema"), "app");
    assert_eq!(buffer.table_name(col(1)).expect("table"), "invoice");
    assert_eq!(buffer.catalog_name(col(1)).expect("catalog"), "main");
    // isAutoIncrement(int) / isCaseSensitive(int) / isSearchable(int)。
    assert!(buffer.is_auto_increment(col(1)).expect("auto increment"));
    assert!(!buffer.is_case_sensitive(col(1)).expect("case sensitive"));
    assert!(buffer.is_searchable(col(1)).expect("searchable"));
    // isCurrency(int) / isSigned(int) / isNullable(int)。
    assert!(buffer.is_currency(col(1)).expect("currency"));
    assert!(buffer.is_signed(col(1)).expect("signed"));
    assert_eq!(
        buffer.nullability(col(1)).expect("nullability"),
        ColumnNullability::Nullable
    );
    // isReadOnly(int) / isWritable(int) / isDefinitelyWritable(int)。
    assert!(!buffer.is_read_only(col(1)).expect("read only"));
    assert!(buffer.is_writable(col(1)).expect("writable"));
    assert!(buffer
        .is_definitely_writable(col(1))
        .expect("definitely writable"));
}

/// `ResultSetMetaData` 的 adapter 层：`RowSetMetaDataBuffer` 的 canonical `Wrapper` 身份。
///
/// 对应 Java：`java.sql.ResultSetMetaData#isWrapperFor(java.lang.Class)`、
/// `unwrap(java.lang.Class)`（继承自 `java.sql.Wrapper`）。
#[test]
fn result_set_meta_data_row_set_buffer_backend_exposes_wrapper_identity() {
    let buffer = rich_row_set_metadata_buffer();

    // isWrapperFor(Class)：目标是 canonical ResultSetMetaData 接口时返回 true。
    assert!(buffer
        .is_wrapper_for(Some(TypeId::of::<dyn ResultSetMetaData>()))
        .expect("is wrapper for"));
    // isWrapperFor(Class)：无关目标返回 false。
    assert!(!buffer
        .is_wrapper_for(Some(TypeId::of::<dyn ParameterMetaData>()))
        .expect("is wrapper for unrelated"));

    // unwrap(Class)：解包到同一 canonical ResultSetMetaData 视图，且列数保持不变。
    let unwrapped = buffer
        .unwrap(Some(TypeId::of::<dyn ResultSetMetaData>()))
        .expect("unwrap");
    match unwrapped {
        StandardUnwrapped::ResultSetMetaData(meta_data) => {
            assert_eq!(meta_data.column_count(), 1);
        }
        other => panic!("unexpected canonical view: {other:?}"),
    }
}

/// `ParameterMetaData` 的 canonical 代理层：参数可空性。
///
/// 对应 Java：`java.sql.ParameterMetaData#isNullable(int)`。
/// canonical trait 通过 `ParameterMetaData::parameter(int)` 返回的
/// `ParameterDescriptor::nullability()` 暴露该语义，取值与 Java 的
/// `parameterNoNulls(0)` / `parameterNullable(1)` / `parameterNullableUnknown(2)` 一致。
#[test]
fn parameter_meta_data_canonical_trait_exposes_parameter_nullability() {
    let metadata = CanonicalParameterMetaData::with_two_parameters();
    let view: &dyn ParameterMetaData = &metadata;

    // getParameterCount()：参数个数。
    assert_eq!(view.parameter_count(), 2);
    // isNullable(int)：驱动没有提供可空性明细时返回 Unknown（Java 常量 2）。
    let descriptor = view.parameter(param(1)).expect("parameter descriptor");
    assert_eq!(descriptor.nullability(), ParameterNullability::Unknown);
    assert_eq!(descriptor.nullability().rdbc_code(), 2);
    // getParameterMode(int)：普通 PreparedStatement 参数是输入参数。
    assert_eq!(descriptor.mode(), ParameterMode::In);
    // getParameterTypeName(int)：参数 SQL 类型名。
    assert_eq!(descriptor.type_name(), "INTEGER");
    // isNullable(int)：1-based 越界下标返回错误。
    assert_eq!(
        view.parameter(param(3)).expect_err("out of range").kind(),
        RdbcErrorKind::InvalidArgument
    );
}

/// `ParameterMetaData` 的 canonical `Wrapper` 身份：`isWrapperFor` 与 `unwrap`。
///
/// 对应 Java：`java.sql.ParameterMetaData#isWrapperFor(java.lang.Class)`、
/// `unwrap(java.lang.Class)`（继承自 `java.sql.Wrapper`）。
#[test]
fn parameter_meta_data_wrapper_identity_round_trips_through_canonical_view() {
    let metadata = CanonicalParameterMetaData::with_two_parameters();
    let view: &dyn Wrapper = &metadata;

    // isWrapperFor(Class)：目标是 canonical ParameterMetaData 接口时返回 true。
    assert!(view
        .is_wrapper_for(Some(TypeId::of::<dyn ParameterMetaData>()))
        .expect("is wrapper for"));
    // isWrapperFor(Class)：目标是 Wrapper 自身时返回 true。
    assert!(view
        .is_wrapper_for(Some(TypeId::of::<dyn Wrapper>()))
        .expect("is wrapper for wrapper"));
    // isWrapperFor(Class)：无关目标返回 false。
    assert!(!view
        .is_wrapper_for(Some(TypeId::of::<dyn ResultSetMetaData>()))
        .expect("is wrapper for unrelated"));

    // unwrap(Class)：解包到同一 canonical ParameterMetaData 视图，且参数个数保持不变。
    let unwrapped = view
        .unwrap(Some(TypeId::of::<dyn ParameterMetaData>()))
        .expect("unwrap");
    match unwrapped {
        StandardUnwrapped::ParameterMetaData(meta_data) => {
            assert_eq!(meta_data.parameter_count(), 2);
        }
        other => panic!("unexpected canonical view: {other:?}"),
    }
}

/// `ResultSetMetaData` 的 adapter 层负例：越界列号必须返回错误。
///
/// 对应 Java：`java.sql.ResultSetMetaData` 的 1-based 列边界语义。
/// 该负例保证 adapter 层的列属性不是无条件的伪造成功。
#[test]
fn result_set_meta_data_backends_reject_out_of_range_column() {
    let snapshot = rich_metadata_snapshot();
    let buffer = rich_row_set_metadata_buffer();

    assert_eq!(
        snapshot
            .column_label(col(2))
            .expect_err("snapshot out of range")
            .kind(),
        RdbcErrorKind::InvalidArgument
    );
    assert_eq!(
        buffer
            .column_label(col(2))
            .expect_err("buffer out of range")
            .kind(),
        RdbcErrorKind::SqlException
    );
}
