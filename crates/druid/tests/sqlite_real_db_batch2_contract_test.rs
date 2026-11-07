//! SQLite real_db 分层证据第二批契约测试（druid 生产路径）。
//!
//! 覆盖三类 real_db=UNASSESSED 且 capability=PARTIAL 的账本行（共 88 个 identity）：
//!
//! 1. `java.sql.DatabaseMetaData`（18 行）：经 `SqlxConnectionFactory`（真实 SQLite
//!    `sqlite::memory:`）创建物理连接，包进 canonical `DruidConnectionHolder` 后由
//!    `DruidPooledConnection#database_meta_data()` 拿到生产代理
//!    `DatabaseMetaDataProxyImpl`，后端是真实 SQLite 内存库（`SqlxDatabaseMetaData`）；
//! 2. `java.sql.ResultSetMetaData`（23 行）：经真实预编译语句
//!    `prepare_statement("SELECT ...")` → `result_set_meta_data()` 取得由 SQLite
//!    `describe` 真实生成的 `ResultSetMetaDataSnapshot`；
//! 3. Temporal 家族 `java.sql.Date`/`Time`/`Timestamp`（47 行）：语义边界为
//!    **ext trait 方法作用于从真实数据库读回的值**——先在真实 SQLite 中建
//!    DATE/TIME/DATETIME 列并写入行，再经 `execute_prepared_query` 读回
//!    `NaiveDate`/`NaiveTime`/`NaiveDateTime`，随后在其上驱动
//!    `DateExt`/`TimeExt`/`TimestampExt` 全部方法并精确断言。
//!
//! 所有断言均来自数据库真实返回值或真实读回值；证据只对被测后端（SQLite）成立。
//! 对应 Java：`java.sql.DatabaseMetaData`、`java.sql.ResultSetMetaData`、
//! `java.sql.Date`、`java.sql.Time`、`java.sql.Timestamp`（Java 8 公共方法台账）。

#![allow(deprecated)] // java.sql.Date/Time 的废弃字段访问器在 JDK 8 语义下必须真实调用并断言精确错误

use std::any::TypeId;
use std::sync::Arc;
use std::time::Duration;

use chrono::{NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, TimeZone};
use druid::core::{Connection, ConnectionFactory, DruidConnectionHolder, DruidPooledConnection};
use druid_rdbc::error::RdbcError;
use druid_rdbc::metadata::{
    ColumnNullability, DatabaseMetaData, DatabaseMetaDataInfoExt, DatabaseMetaDataLimitsExt,
    DatabaseMetaDataQueryExt, DatabaseMetaDataSqlCapabilitiesExt, ResultSetColumnType,
    ResultSetMetaData, TablesQuery,
};
use druid_rdbc::result_set::{ColumnIndex, ResultSetExt};
use druid_rdbc::statement::{PreparedStatement, StatementOptions};
use druid_rdbc::types::{DateExt, RdbcCalendarArgument, TimeExt, TimestampExt, Types, Value};
use druid_rdbc::wrapper::StandardUnwrapped;
use druid_wrapper::sqlx::SqlxConnectionFactory;

/// 建立一条连接真实 SQLite 内存库（sqlx `sqlite::memory:`）的 pooled connection。
///
/// 与 `metadata_family_adapter_layer_contract_test` 同一 canonical 构造路径，只是
/// 物理连接改由支持 `describe` 的 `SqlxConnectionFactory` 创建，使
/// `prepare_statement` 能拿到真实列元数据。
async fn make_pooled() -> DruidPooledConnection {
    let factory = SqlxConnectionFactory::new("sqlite::memory:");
    let physical = factory
        .create()
        .await
        .expect("真实 SQLite（sqlx sqlite::memory:）连接必须打开");
    let holder = DruidConnectionHolder::with_standard_connection(physical, 1, Duration::ZERO, 0)
        .await
        .expect("canonical holder");
    DruidPooledConnection::with_standard_holder(
        holder,
        "sqlite-real-db-batch2".to_owned(),
        None,
        false,
        false,
        Box::new(|_, _| false),
    )
}

/// 建元数据/时间类型共用表 `t_meta` 并插入一行真实数据。
///
/// DATE/TIME/DATETIME 列分别写入真实日期、时刻与时间戳；`note` 留 SQL NULL。
async fn seeded_pooled() -> DruidPooledConnection {
    let mut pooled = make_pooled().await;
    pooled
        .exec(
            "CREATE TABLE t_meta (id INTEGER PRIMARY KEY, name TEXT NOT NULL, \
             event_date DATE NOT NULL, event_time TIME NOT NULL, \
             event_at DATETIME NOT NULL, note TEXT)",
            Vec::new(),
        )
        .await
        .expect("真实 SQLite 建表必须成功");
    pooled
        .exec(
            "INSERT INTO t_meta VALUES (?, ?, ?, ?, ?, ?)",
            vec![
                Value::Int(1),
                Value::String("meta".to_owned()),
                Value::Date(NaiveDate::from_ymd_opt(2026, 7, 29).expect("fixture date")),
                Value::Time(NaiveTime::from_hms_opt(18, 17, 16).expect("fixture time")),
                Value::Timestamp(NaiveDateTime::new(
                    NaiveDate::from_ymd_opt(2026, 7, 29).expect("fixture date"),
                    NaiveTime::from_hms_nano_opt(18, 17, 16, 500_000_000).expect("fixture time"),
                )),
                Value::Null,
            ],
        )
        .await
        .expect("真实 SQLite 插入必须成功");
    pooled
}

/// 拿到经 DruidPooledConnection 管控的真实 DatabaseMetaData 代理。
///
/// 返回值同时携带持有租约的 pooled connection：租约必须存活到测试结束，
/// 否则代理会以 `ConnectionDiscarded` 拒绝后续请求。
async fn leased_meta() -> (DruidPooledConnection, Box<dyn DatabaseMetaData>) {
    let mut pooled = make_pooled().await;
    let meta = pooled
        .database_meta_data()
        .await
        .expect("database metadata 必须可用");
    (pooled, meta)
}

/// 经真实预编译语句的元数据入口取得 ResultSetMetaData 快照。
///
/// `SELECT` 六列覆盖 INTEGER/TEXT/DATE/TIME/DATETIME/可空 TEXT；快照由 SQLite
/// `describe` 真实生成，`prepared` 与 pooled connection 都必须存活到断言结束。
async fn leased_rsmd() -> (
    DruidPooledConnection,
    Box<dyn PreparedStatement>,
    Arc<dyn ResultSetMetaData>,
) {
    let mut pooled = seeded_pooled().await;
    let prepared = pooled
        .prepare_statement(
            "SELECT id, name, event_date, event_time, event_at, note FROM t_meta WHERE id = 1",
            StatementOptions::default(),
        )
        .await
        .expect("真实预编译语句必须创建成功");
    let meta = prepared
        .result_set_meta_data()
        .expect("预编译语句必须携带真实结果集元数据");
    (pooled, prepared, meta)
}

/// 从真实 SQLite 读回 DATE/TIME/DATETIME 三个值，作为 Temporal ext 的载体。
async fn read_back_temporal() -> (DruidPooledConnection, NaiveDate, NaiveTime, NaiveDateTime) {
    let mut pooled = seeded_pooled().await;
    let mut prepared = pooled
        .prepare_statement(
            "SELECT event_date, event_time, event_at FROM t_meta WHERE id = 1",
            StatementOptions::default(),
        )
        .await
        .expect("真实预编译查询必须创建成功");
    let mut rows = prepared
        .execute_prepared_query()
        .await
        .expect("真实 SQLite 预编译查询必须执行成功");
    assert!(
        rows.next().await.expect("结果集遍历必须成功"),
        "t_meta 必须有一行真实数据"
    );
    let date = rows
        .date(
            ColumnIndex::new(1).expect("列序号合法"),
            &RdbcCalendarArgument::Unspecified,
        )
        .expect("getDate 必须真实解码")
        .expect("event_date 必须非 NULL");
    let time = rows
        .time(
            ColumnIndex::new(2).expect("列序号合法"),
            &RdbcCalendarArgument::Unspecified,
        )
        .expect("getTime 必须真实解码")
        .expect("event_time 必须非 NULL");
    let timestamp = rows
        .timestamp(
            ColumnIndex::new(3).expect("列序号合法"),
            &RdbcCalendarArgument::Unspecified,
        )
        .expect("getTimestamp 必须真实解码")
        .expect("event_at 必须非 NULL");
    rows.close().await.expect("结果集必须关闭");
    prepared.close().await.expect("预编译语句必须关闭");
    (pooled, date, time, timestamp)
}

/// 把本地日期时间换算成 epoch 毫秒（进程默认时区）。
///
/// 断言使用的日期均在无夏令时切换的本地时刻上，`single()` 保证表示唯一。
fn local_millis(value: NaiveDateTime) -> i64 {
    chrono::Local
        .from_local_datetime(&value)
        .single()
        .expect("本地时间表示必须唯一")
        .timestamp_millis()
}

/// 断言错误为 InvalidArgument 且消息与期望逐字一致。
fn expect_invalid_argument(error: RdbcError, message: &str) {
    match error {
        RdbcError::InvalidArgument(actual) => {
            assert_eq!(actual, message, "参数错误消息必须与 JDK 8 语义逐字一致");
        }
        other => panic!("必须是 InvalidArgument({message})，实际 {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// java.sql.DatabaseMetaData#isWrapperFor / #unwrap @java.sql.Wrapper
// ---------------------------------------------------------------------------

/// real_db：`Wrapper::is_wrapper_for`/`unwrap` 在真实 SQLite 的 DMD 生产代理上实现。
///
/// 断言：canonical `dyn DatabaseMetaData` 目标为真、`dyn Connection` 目标为假；
/// unwrap 返回 `StandardUnwrapped::DatabaseMetaData` 视图；`None` 目标返回精确
/// `InvalidArgument`；未实现目标返回 SQLState 0A000 的 FeatureNotSupported。
/// 对应 Java：`java.sql.Wrapper#isWrapperFor`、`java.sql.Wrapper#unwrap`。
#[tokio::test]
async fn sqlite_real_db_batch2_dmd_wrapper_identity() {
    let (_pooled, meta) = leased_meta().await;
    assert!(
        meta.is_wrapper_for(Some(TypeId::of::<dyn DatabaseMetaData>()))
            .expect("is_wrapper_for 必须支持 canonical 目标"),
        "DMD 代理必须报告自身为 canonical DatabaseMetaData 包装器"
    );
    assert!(
        !meta
            .is_wrapper_for(Some(TypeId::of::<dyn druid_rdbc::connection::Connection>()))
            .expect("is_wrapper_for 必须支持非包装目标"),
        "DMD 代理不得声称实现 canonical Connection 接口"
    );
    assert!(
        matches!(
            meta.unwrap(Some(TypeId::of::<dyn DatabaseMetaData>())),
            Ok(StandardUnwrapped::DatabaseMetaData(_))
        ),
        "unwrap 必须返回 canonical DatabaseMetaData 视图"
    );
    match meta.unwrap(None) {
        Err(RdbcError::InvalidArgument(message)) => {
            assert_eq!(
                message, "wrapper target must not be null",
                "空 unwrap 目标必须保持标准错误消息"
            );
        }
        other => panic!("unwrap(None) 必须是 InvalidArgument，实际 {other:?}"),
    }
    match meta.unwrap(Some(TypeId::of::<dyn druid_rdbc::connection::Connection>())) {
        Err(RdbcError::SqlException(exception)) => {
            assert_eq!(
                exception.kind(),
                druid::core::SqlExceptionKind::FeatureNotSupported,
                "解包到不支持目标必须是 SQLFeatureNotSupportedException"
            );
            assert_eq!(
                exception.sql_state(),
                Some("0A000"),
                "feature-not-supported 解包必须保持 SQLState 0A000"
            );
        }
        other => panic!("不支持的 unwrap 目标必须是 SQL 异常，实际 {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// java.sql.DatabaseMetaData#getCatalogSeparator / getDatabaseProductName /
// getDriverName / getDriverVersion / getIdentifierQuoteString /
// getSearchStringEscape / getURL / getUserName
// ---------------------------------------------------------------------------

/// real_db：DMD 信息族 ext 方法在真实 SQLite 后端上的精确返回值。
///
/// 断言：catalog 分隔符 `.`、产品名 `SQLite`、驱动名 `sqlx`、驱动版本等于
/// workspace 版本、标识符引用 `"`、LIKE 转义 `\`、URL 为连接串原值、
/// SQLite 无用户名返回 `None`（保留 Java null 语义）。
/// 对应 Java：`DatabaseMetaData#getCatalogSeparator` 等八个信息方法。
#[tokio::test]
async fn sqlite_real_db_batch2_dmd_info_ext_strings() {
    let (_pooled, mut meta) = leased_meta().await;
    assert_eq!(
        meta.get_catalog_separator()
            .await
            .expect("get_catalog_separator 必须支持"),
        Some(".".to_owned()),
        "SQLite 后端必须报告 catalog 分隔符 \".\""
    );
    assert_eq!(
        meta.get_database_product_name()
            .await
            .expect("get_database_product_name 必须支持"),
        Some("SQLite".to_owned()),
        "真实 SQLite 后端必须报告产品名 SQLite"
    );
    assert_eq!(
        meta.get_driver_name()
            .await
            .expect("get_driver_name 必须支持"),
        Some("sqlx".to_owned()),
        "sqlx 后端必须报告驱动名 sqlx"
    );
    assert_eq!(
        meta.get_driver_version()
            .await
            .expect("get_driver_version 必须支持"),
        Some(env!("CARGO_PKG_VERSION").to_owned()),
        "sqlx 后端必须报告与 crate 一致的驱动版本"
    );
    assert_eq!(
        meta.get_identifier_quote_string()
            .await
            .expect("get_identifier_quote_string 必须支持"),
        Some("\"".to_owned()),
        "SQLite 后端必须用双引号引用标识符"
    );
    assert_eq!(
        meta.get_search_string_escape()
            .await
            .expect("get_search_string_escape 必须支持"),
        Some("\\".to_owned()),
        "SQLite 后端必须用反斜杠转义 LIKE 通配符"
    );
    assert_eq!(
        meta.get_url().await.expect("get_url 必须支持"),
        Some("sqlite::memory:".to_owned()),
        "get_url 必须返回真实连接串"
    );
    assert_eq!(
        meta.get_user_name().await.expect("get_user_name 必须支持"),
        None,
        "SQLite 后端不暴露用户名，必须保持 Java null 语义"
    );
}

// ---------------------------------------------------------------------------
// java.sql.DatabaseMetaData#isReadOnly()
// ---------------------------------------------------------------------------

/// real_db：`is_read_only` 经生产代理委派真实 SQLite 会话状态。
///
/// 断言：以读写模式建立的真实 SQLite 连接返回精确 `false`。
/// 对应 Java：`DatabaseMetaData#isReadOnly`。
#[tokio::test]
async fn sqlite_real_db_batch2_dmd_read_only() {
    let (_pooled, mut meta) = leased_meta().await;
    assert!(
        !meta.is_read_only().await.expect("is_read_only 必须支持"),
        "标准读写的真实 SQLite 连接不得报告为只读"
    );
}

// ---------------------------------------------------------------------------
// java.sql.DatabaseMetaData#getMaxConnections / supportsTransactionIsolationLevel /
// supportsTransactions
// ---------------------------------------------------------------------------

/// real_db：DMD 限制族 ext 方法在真实 SQLite 后端上的精确返回值。
///
/// 断言：最大连接数 0（JDBC 语义 UNKNOWN/无限制）；隔离级别仅接受
/// TRANSACTION_SERIALIZABLE(8)，拒绝 READ_COMMITTED(2)；支持事务为真。
/// 对应 Java：`DatabaseMetaData#getMaxConnections` 等三个限制方法。
#[tokio::test]
async fn sqlite_real_db_batch2_dmd_limits_ext() {
    let (_pooled, mut meta) = leased_meta().await;
    assert_eq!(
        meta.get_max_connections()
            .await
            .expect("get_max_connections 必须支持"),
        0,
        "SQLite 后端报告无连接上限声明（0）"
    );
    assert!(
        meta.supports_transaction_isolation_level(8)
            .await
            .expect("级别 8 必须可应答"),
        "真实 SQLite 后端必须接受 TRANSACTION_SERIALIZABLE (8)"
    );
    assert!(
        !meta
            .supports_transaction_isolation_level(2)
            .await
            .expect("级别 2 必须可应答"),
        "真实 SQLite 后端必须拒绝 READ_COMMITTED (2)"
    );
    assert!(
        meta.supports_transactions()
            .await
            .expect("supports_transactions 必须支持"),
        "真实 SQLite 后端必须声明支持事务"
    );
}

// ---------------------------------------------------------------------------
// java.sql.DatabaseMetaData#supportsBatchUpdates / supportsNamedParameters /
// supportsSavepoints
// ---------------------------------------------------------------------------

/// real_db：DMD 查询能力族 ext 方法在真实 SQLite 后端上的精确声明。
///
/// 断言：批量更新 `true`、命名参数 `true`（SQLite 后端键）、保存点 `true`。
/// 对应 Java：`DatabaseMetaData#supportsBatchUpdates` 等三个能力方法。
#[tokio::test]
async fn sqlite_real_db_batch2_dmd_query_ext() {
    let (_pooled, mut meta) = leased_meta().await;
    assert!(
        meta.supports_batch_updates()
            .await
            .expect("supports_batch_updates 必须支持"),
        "SQLite 后端必须声明支持批量更新"
    );
    assert!(
        meta.supports_named_parameters()
            .await
            .expect("supports_named_parameters 必须支持"),
        "SQLite 后端必须声明支持命名参数"
    );
    assert!(
        meta.supports_savepoints()
            .await
            .expect("supports_savepoints 必须支持"),
        "SQLite 后端必须声明支持保存点"
    );
}

// ---------------------------------------------------------------------------
// java.sql.DatabaseMetaData#getTables(String,String,String,String[])
// ---------------------------------------------------------------------------

/// real_db：`tables` 在真实 SQLite 上执行 live `sqlite_master` 查询。
///
/// 断言：模式 `t_meta` 命中真实建出的表，TABLE_NAME=`t_meta`、TABLE_TYPE=`TABLE`，
/// 且结果集恰好一行（无多余的 sqlite 内部对象）。
/// 对应 Java：`DatabaseMetaData#getTables`。
#[tokio::test]
async fn sqlite_real_db_batch2_dmd_get_tables() {
    let mut pooled = seeded_pooled().await;
    let mut meta = pooled
        .database_meta_data()
        .await
        .expect("database metadata 必须可用");
    let mut tables = meta
        .tables(TablesQuery {
            catalog: None,
            schema_pattern: None,
            table_name_pattern: Some("t_meta".to_owned()),
            table_types: None,
        })
        .await
        .expect("getTables 必须在真实 SQLite 上执行");
    assert!(tables.next().await.expect("getTables 结果集遍历必须成功"));
    assert_eq!(
        tables
            .string_by_label("TABLE_NAME")
            .expect("TABLE_NAME 列必须可读")
            .as_deref(),
        Some("t_meta"),
        "live 表清单必须包含真实建出的 t_meta"
    );
    assert_eq!(
        tables
            .string_by_label("TABLE_TYPE")
            .expect("TABLE_TYPE 列必须可读")
            .as_deref(),
        Some("TABLE"),
        "真实建出的表必须是 TABLE 类型"
    );
    assert!(
        !tables.next().await.expect("getTables 结果集遍历必须成功"),
        "模式 t_meta 只能命中一行"
    );
    tables.close().await.expect("getTables 结果集必须关闭");
}

// ---------------------------------------------------------------------------
// java.sql.ResultSetMetaData#isWrapperFor / #unwrap @java.sql.Wrapper
// ---------------------------------------------------------------------------

/// real_db：`Wrapper::is_wrapper_for`/`unwrap` 在真实 describe 生成的快照上实现。
///
/// 断言：canonical `dyn ResultSetMetaData` 目标为真、unwrap 返回
/// `StandardUnwrapped::ResultSetMetaData` 视图；`None` 目标返回精确
/// `InvalidArgument`；未实现目标返回 SQLState 0A000。
/// 对应 Java：`java.sql.Wrapper#isWrapperFor`、`java.sql.Wrapper#unwrap`。
#[tokio::test]
async fn sqlite_real_db_batch2_rsmd_wrapper_identity() {
    let (_pooled, _prepared, meta) = leased_rsmd().await;
    assert!(
        meta.is_wrapper_for(Some(TypeId::of::<dyn ResultSetMetaData>()))
            .expect("is_wrapper_for 必须支持 canonical 目标"),
        "快照必须报告自身为 canonical ResultSetMetaData 包装器"
    );
    assert!(
        matches!(
            meta.unwrap(Some(TypeId::of::<dyn ResultSetMetaData>())),
            Ok(StandardUnwrapped::ResultSetMetaData(_))
        ),
        "unwrap 必须返回 canonical ResultSetMetaData 视图"
    );
    match meta.unwrap(None) {
        Err(RdbcError::InvalidArgument(message)) => {
            assert_eq!(
                message, "wrapper target must not be null",
                "空 unwrap 目标必须保持标准错误消息"
            );
        }
        other => panic!("unwrap(None) 必须是 InvalidArgument，实际 {other:?}"),
    }
    match meta.unwrap(Some(TypeId::of::<dyn druid_rdbc::connection::Connection>())) {
        Err(RdbcError::SqlException(exception)) => {
            assert_eq!(
                exception.kind(),
                druid::core::SqlExceptionKind::FeatureNotSupported,
                "解包到不支持目标必须是 SQLFeatureNotSupportedException"
            );
            assert_eq!(
                exception.sql_state(),
                Some("0A000"),
                "feature-not-supported 解包必须保持 SQLState 0A000"
            );
        }
        other => panic!("不支持的 unwrap 目标必须是 SQL 异常，实际 {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// java.sql.ResultSetMetaData#getColumnCount / getColumnName / getColumnLabel
// ---------------------------------------------------------------------------

/// real_db：真实 SQLite describe 的列宽度、列名与列标签。
///
/// 断言：`column_count` 精确为 6；第 1/2/6 列的列名与标签均为 SQLite 返回的
/// 真实列名 `id`/`name`/`note`（describe 阶段 label 与 name 同源）。
/// 对应 Java：`ResultSetMetaData#getColumnCount` 等三个方法。
#[tokio::test]
async fn sqlite_real_db_batch2_rsmd_column_shape() {
    let (_pooled, _prepared, meta) = leased_rsmd().await;
    assert_eq!(
        meta.column_count(),
        6,
        "真实 SELECT 六列的元数据宽度必须为 6"
    );
    assert_eq!(
        meta.column_name(ColumnIndex::new(1).expect("列序号合法"))
            .expect("column_name 必须支持"),
        "id",
        "第 1 列列名必须是 SQLite 真实列名 id"
    );
    assert_eq!(
        meta.column_label(ColumnIndex::new(2).expect("列序号合法"))
            .expect("column_label 必须支持"),
        "name",
        "第 2 列标签必须是真实列名 name"
    );
    assert_eq!(
        meta.column_name(ColumnIndex::new(6).expect("列序号合法"))
            .expect("column_name 必须支持"),
        "note",
        "第 6 列列名必须是真实列名 note"
    );
    match meta.column(ColumnIndex::new(7).expect("列序号合法")) {
        Err(RdbcError::InvalidArgument(message)) => {
            assert_eq!(
                message, "column index 7 exceeds metadata width",
                "越界列必须返回精确错误"
            );
        }
        other => panic!("越界列必须返回 InvalidArgument，实际 {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// java.sql.ResultSetMetaData#getColumnType / getColumnTypeName / getColumnClassName
// ---------------------------------------------------------------------------

/// real_db：真实 SQLite 声明类型到 JDBC 类型码、类型名与类名的映射。
///
/// 断言：INTEGER→类型码 4、DATE→91、DATETIME→93；类型名保持 SQLite 原声明
/// `INTEGER`/`DATE`/`DATETIME`；SQLite describe 不提供类名，返回空串约定。
/// 对应 Java：`ResultSetMetaData#getColumnType` 等三个方法。
#[tokio::test]
async fn sqlite_real_db_batch2_rsmd_column_types() {
    let (_pooled, _prepared, meta) = leased_rsmd().await;
    let first = ColumnIndex::new(1).expect("列序号合法");
    let date = ColumnIndex::new(3).expect("列序号合法");
    let stamp = ColumnIndex::new(5).expect("列序号合法");
    assert_eq!(
        meta.column_type(first).expect("column_type 必须支持"),
        ResultSetColumnType::Jdbc(Types::INTEGER),
        "INTEGER 列必须映射 java.sql.Types.INTEGER"
    );
    assert_eq!(
        meta.column_type(date).expect("column_type 必须支持"),
        ResultSetColumnType::Jdbc(Types::DATE),
        "DATE 列必须映射 java.sql.Types.DATE"
    );
    assert_eq!(
        meta.column_type(stamp).expect("column_type 必须支持"),
        ResultSetColumnType::Jdbc(Types::TIMESTAMP),
        "DATETIME 列必须映射 java.sql.Types.TIMESTAMP"
    );
    assert_eq!(
        meta.column_type_name(first)
            .expect("column_type_name 必须支持"),
        "INTEGER",
        "类型名必须保留 SQLite 原声明 INTEGER"
    );
    assert_eq!(
        meta.column_type_name(date)
            .expect("column_type_name 必须支持"),
        "DATE",
        "类型名必须保留 SQLite 原声明 DATE"
    );
    assert_eq!(
        meta.column_type_name(stamp)
            .expect("column_type_name 必须支持"),
        "DATETIME",
        "类型名必须保留 SQLite 原声明 DATETIME"
    );
    assert_eq!(
        meta.column_class_name(first)
            .expect("column_class_name 必须支持"),
        "",
        "SQLite describe 不提供列类名，快照保持空串约定"
    );
}

// ---------------------------------------------------------------------------
// java.sql.ResultSetMetaData#isAutoIncrement / isCaseSensitive / isCurrency /
// isSearchable / isSigned
// ---------------------------------------------------------------------------

/// real_db：真实 SQLite describe 推导的列标志。
///
/// 断言：自增与货币标志为 `false`；TEXT 列区分大小写、INTEGER 列不区分；
/// 全部列可检索；INTEGER 列有符号、TEXT 列无符号。
/// 对应 Java：`ResultSetMetaData#isAutoIncrement` 等五个方法。
#[tokio::test]
async fn sqlite_real_db_batch2_rsmd_column_flags() {
    let (_pooled, _prepared, meta) = leased_rsmd().await;
    let first = ColumnIndex::new(1).expect("列序号合法");
    let text = ColumnIndex::new(2).expect("列序号合法");
    assert!(
        !meta
            .is_auto_increment(first)
            .expect("is_auto_increment 必须支持"),
        "普通 INTEGER 主键列经 describe 不声明自增"
    );
    assert!(
        meta.is_case_sensitive(text)
            .expect("is_case_sensitive 必须支持"),
        "TEXT 列必须区分大小写"
    );
    assert!(
        !meta
            .is_case_sensitive(first)
            .expect("is_case_sensitive 必须支持"),
        "INTEGER 列不区分大小写"
    );
    assert!(
        !meta.is_currency(first).expect("is_currency 必须支持"),
        "SQLite 列不声明货币语义"
    );
    assert!(
        meta.is_searchable(first).expect("is_searchable 必须支持"),
        "WHERE 可用列必须可检索"
    );
    assert!(
        meta.is_signed(first).expect("is_signed 必须支持"),
        "INTEGER 列必须有符号"
    );
    assert!(
        !meta.is_signed(text).expect("is_signed 必须支持"),
        "TEXT 列必须无符号"
    );
}

// ---------------------------------------------------------------------------
// java.sql.ResultSetMetaData#isNullable(int)
// ---------------------------------------------------------------------------

/// real_db：真实 SQLite describe 推导的可空性。
///
/// 断言：显式 `NOT NULL` 的 `name` 列为 `NoNulls`；无约束的 `note` 列保持
/// 非不可空（Nullable 或 Unknown，SQLite describe 对无样本 NULL 不做强断言）；
/// 越界列返回精确错误。
/// 对应 Java：`ResultSetMetaData#isNullable`。
#[tokio::test]
async fn sqlite_real_db_batch2_rsmd_nullability() {
    let (_pooled, _prepared, meta) = leased_rsmd().await;
    assert_eq!(
        meta.nullability(ColumnIndex::new(2).expect("列序号合法"))
            .expect("nullability 必须支持"),
        ColumnNullability::NoNulls,
        "显式 NOT NULL 的 name 列必须是 NoNulls"
    );
    let note = meta
        .nullability(ColumnIndex::new(6).expect("列序号合法"))
        .expect("nullability 必须支持");
    assert_ne!(
        note,
        ColumnNullability::NoNulls,
        "无约束的 note 列不得被断言为 NoNulls"
    );
    match meta.nullability(ColumnIndex::new(7).expect("列序号合法")) {
        Err(RdbcError::InvalidArgument(message)) => {
            assert_eq!(
                message, "column index 7 exceeds metadata width",
                "越界列必须返回精确错误"
            );
        }
        other => panic!("越界列必须返回 InvalidArgument，实际 {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// java.sql.ResultSetMetaData#getColumnDisplaySize / getPrecision / getScale
// ---------------------------------------------------------------------------

/// real_db：真实 SQLite describe 未提供数值维度时的精确约定值。
///
/// 断言：display size、precision、scale 均为 describe 约定的 `0`；越界列返回
/// 精确错误。
/// 对应 Java：`ResultSetMetaData#getColumnDisplaySize` 等三个方法。
#[tokio::test]
async fn sqlite_real_db_batch2_rsmd_dimensions() {
    let (_pooled, _prepared, meta) = leased_rsmd().await;
    let first = ColumnIndex::new(1).expect("列序号合法");
    assert_eq!(
        meta.column_display_size(first)
            .expect("column_display_size 必须支持"),
        0,
        "SQLite describe 不提供显示宽度，保持 0"
    );
    assert_eq!(
        meta.precision(first).expect("precision 必须支持"),
        0,
        "SQLite describe 不提供精度，保持 0"
    );
    assert_eq!(
        meta.scale(first).expect("scale 必须支持"),
        0,
        "SQLite describe 不提供刻度，保持 0"
    );
    match meta.precision(ColumnIndex::new(7).expect("列序号合法")) {
        Err(RdbcError::InvalidArgument(message)) => {
            assert_eq!(
                message, "column index 7 exceeds metadata width",
                "越界列必须返回精确错误"
            );
        }
        other => panic!("越界列必须返回 InvalidArgument，实际 {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// java.sql.ResultSetMetaData#getSchemaName / getTableName / getCatalogName
// ---------------------------------------------------------------------------

/// real_db：真实 SQLite describe 未提供列归属时的精确约定值。
///
/// 断言：schema、table、catalog 三个归属字段均为空串（SQLite describe 不携带
/// 归属信息）。
/// 对应 Java：`ResultSetMetaData#getSchemaName` 等三个方法。
#[tokio::test]
async fn sqlite_real_db_batch2_rsmd_origin() {
    let (_pooled, _prepared, meta) = leased_rsmd().await;
    let first = ColumnIndex::new(1).expect("列序号合法");
    assert_eq!(
        meta.schema_name(first).expect("schema_name 必须支持"),
        "",
        "SQLite describe 不提供 schema，保持空串"
    );
    assert_eq!(
        meta.table_name(first).expect("table_name 必须支持"),
        "",
        "SQLite describe 不提供表名归属，保持空串"
    );
    assert_eq!(
        meta.catalog_name(first).expect("catalog_name 必须支持"),
        "",
        "SQLite describe 不提供 catalog，保持空串"
    );
}

// ---------------------------------------------------------------------------
// java.sql.ResultSetMetaData#isReadOnly(int) / isWritable / isDefinitelyWritable
// ---------------------------------------------------------------------------

/// real_db：真实 SQLite describe 推导的列可写性三元组。
///
/// 断言：查询结果集列按快照约定为只读（`true`）、不可写且非确定可写（`false`）。
/// 对应 Java：`ResultSetMetaData#isReadOnly(int)` 等三个方法。
#[tokio::test]
async fn sqlite_real_db_batch2_rsmd_writability() {
    let (_pooled, _prepared, meta) = leased_rsmd().await;
    let first = ColumnIndex::new(1).expect("列序号合法");
    assert!(
        meta.is_read_only(first).expect("is_read_only 必须支持"),
        "describe 快照的结果集列按约定只读"
    );
    assert!(
        !meta.is_writable(first).expect("is_writable 必须支持"),
        "describe 快照不声明列可写"
    );
    assert!(
        !meta
            .is_definitely_writable(first)
            .expect("is_definitely_writable 必须支持"),
        "describe 快照不声明列确定可写"
    );
}

// ---------------------------------------------------------------------------
// java.sql.Date#<init>(int,int,int) / <init>(long) / toString / valueOf(String) /
// valueOf(LocalDate)
// ---------------------------------------------------------------------------

/// real_db：`DateExt` 构造与文本族方法作用于真实 SQLite 读回的 DATE 值。
///
/// 语义边界：载体 `NaiveDate` 是从真实 SQLite DATE 列读回的 `2026-07-29`。
/// 断言：字段构造（1900/0 基准）与毫秒构造均复现读回值；JDBC 文本 `2026-07-29`
/// 逐字一致；`valueOf(String)` 支持省前导零并拒绝非法月份；
/// `valueOf(LocalDate)` 保持同一日期。
/// 对应 Java：`java.sql.Date` 的两个构造器与三个静态/文本方法。
#[tokio::test]
async fn sqlite_real_db_batch2_date_read_back_construction() {
    let (_pooled, date, _time, _timestamp) = read_back_temporal().await;
    assert_eq!(
        date,
        NaiveDate::from_ymd_opt(2026, 7, 29).expect("fixture date")
    );
    assert_eq!(
        date.to_jdbc_string(),
        "2026-07-29",
        "JDBC 日期文本必须逐字等于读回值"
    );
    assert_eq!(
        NaiveDate::value_of("2026-07-29").expect("合法 JDBC 日期必须可解析"),
        date,
        "valueOf(String) 必须复现真实读回值"
    );
    assert_eq!(
        NaiveDate::value_of("2026-7-9").expect("省略前导零必须可解析"),
        NaiveDate::from_ymd_opt(2026, 7, 9).expect("loose date"),
        "月份与日期允许省略前导零"
    );
    match NaiveDate::value_of("2026-13-01") {
        Err(RdbcError::InvalidArgument(message)) => {
            assert_eq!(
                message, "invalid java.sql.Date value: '2026-13-01'",
                "非法月份必须保持精确错误"
            );
        }
        other => panic!("非法月份必须是 InvalidArgument，实际 {other:?}"),
    }
    assert_eq!(
        NaiveDate::value_of_local_date(date),
        date,
        "valueOf(LocalDate) 必须保持同一日期"
    );
    assert_eq!(
        NaiveDate::new_date(126, 6, 29).expect("字段构造必须成功"),
        date,
        "1900/0 基准的字段构造必须复现真实读回值"
    );
    let midnight_millis = local_millis(date.and_hms_opt(0, 0, 0).expect("合法时刻"));
    assert_eq!(
        NaiveDate::new_date_from_millis(midnight_millis).expect("毫秒构造必须成功"),
        date,
        "epoch 毫秒经本地时区必须复现真实读回日期"
    );
}

// ---------------------------------------------------------------------------
// java.sql.Date#toLocalDate()
// ---------------------------------------------------------------------------

/// real_db：`to_local_date` 返回真实 SQLite 读回 DATE 的本地日期视图。
///
/// 断言：读回值 `2026-07-29` 的本地日期视图与 chrono 基准日期相等。
/// 对应 Java：`java.sql.Date#toLocalDate`。
#[tokio::test]
async fn sqlite_real_db_batch2_date_local_view() {
    let (_pooled, date, _time, _timestamp) = read_back_temporal().await;
    assert_eq!(
        date.to_local_date(),
        NaiveDate::from_ymd_opt(2026, 7, 29).expect("fixture date"),
        "本地日期视图必须保持真实读回值"
    );
}

// ---------------------------------------------------------------------------
// java.sql.Date#getHours / getMinutes / getSeconds / setHours / setMinutes /
// setSeconds
// ---------------------------------------------------------------------------

/// real_db：`DateExt` 废弃时刻字段族作用于真实 SQLite 读回的 DATE 值。
///
/// JDK 8 语义：`java.sql.Date` 丢弃时刻字段，六个访问器/修改器一律抛
/// `IllegalArgumentException`，Rust 侧映射为精确 `InvalidArgument`，且修改器
/// 不得改动真实读回值。
/// 对应 Java：`java.sql.Date#getHours` 等六个废弃方法。
#[tokio::test]
async fn sqlite_real_db_batch2_date_deprecated_fields() {
    let (_pooled, date, _time, _timestamp) = read_back_temporal().await;
    expect_invalid_argument(
        date.get_hours()
            .expect_err("getHours 必须按 JDK 8 语义失败"),
        "java.sql.Date#getHours is not supported: java.sql.Date has no time-of-day fields",
    );
    expect_invalid_argument(
        date.get_minutes()
            .expect_err("getMinutes 必须按 JDK 8 语义失败"),
        "java.sql.Date#getMinutes is not supported: java.sql.Date has no time-of-day fields",
    );
    expect_invalid_argument(
        date.get_seconds()
            .expect_err("getSeconds 必须按 JDK 8 语义失败"),
        "java.sql.Date#getSeconds is not supported: java.sql.Date has no time-of-day fields",
    );
    let mut mutated = date;
    expect_invalid_argument(
        mutated
            .set_hours(7)
            .expect_err("setHours 必须按 JDK 8 语义失败"),
        "java.sql.Date#setHours is not supported: java.sql.Date has no time-of-day fields",
    );
    expect_invalid_argument(
        mutated
            .set_minutes(8)
            .expect_err("setMinutes 必须按 JDK 8 语义失败"),
        "java.sql.Date#setMinutes is not supported: java.sql.Date has no time-of-day fields",
    );
    expect_invalid_argument(
        mutated
            .set_seconds(9)
            .expect_err("setSeconds 必须按 JDK 8 语义失败"),
        "java.sql.Date#setSeconds is not supported: java.sql.Date has no time-of-day fields",
    );
    assert_eq!(mutated, date, "失败的 set 不得改动真实读回的 DATE 值");
}

// ---------------------------------------------------------------------------
// java.sql.Date#setTime(long) / toInstant()
// ---------------------------------------------------------------------------

/// real_db：`set_time` 与 `to_instant` 作用于真实 SQLite 读回的 DATE 值。
///
/// 断言：`setTime(次日本地零点毫秒)` 真实改写读回日期为次日；`toInstant` 按
/// JDK 8 语义恒定返回不支持（精确 operation）。
/// 对应 Java：`java.sql.Date#setTime`、`java.sql.Date#toInstant`。
#[tokio::test]
async fn sqlite_real_db_batch2_date_set_time() {
    let (_pooled, date, _time, _timestamp) = read_back_temporal().await;
    let next_day = NaiveDate::from_ymd_opt(2026, 7, 30).expect("fixture date");
    let mut updated = date;
    updated
        .set_time(local_millis(
            next_day.and_hms_opt(0, 0, 0).expect("合法时刻"),
        ))
        .expect("setTime 必须成功");
    assert_eq!(updated, next_day, "setTime 必须把读回日期真实改写为次日");
    match updated.to_instant() {
        Err(RdbcError::UnsupportedOperation { operation }) => {
            assert_eq!(
                operation, "java.sql.Date#toInstant",
                "java.sql.Date#toInstant 必须保持 JDK 8 不支持语义"
            );
        }
        other => panic!("java.sql.Date#toInstant 必须返回 UnsupportedOperation，实际 {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// java.sql.Time#<init>(int,int,int) / <init>(long) / toString / valueOf(String) /
// valueOf(LocalTime)
// ---------------------------------------------------------------------------

/// real_db：`TimeExt` 构造与文本族方法作用于真实 SQLite 读回的 TIME 值。
///
/// 语义边界：载体 `NaiveTime` 是从真实 SQLite TIME 列读回的 `18:17:16`。
/// 断言：JDBC 时刻文本逐字一致；`valueOf(String)` 支持省前导零并拒绝缺秒
/// 文本；字段构造（宽松进位）与毫秒构造（以真实读回 TIMESTAMP 的毫秒为基准）
/// 均复现读回值；`valueOf(LocalTime)` 保持同一时刻。
/// 对应 Java：`java.sql.Time` 的两个构造器与三个静态/文本方法。
#[tokio::test]
async fn sqlite_real_db_batch2_time_read_back_construction() {
    let (_pooled, date, time, _timestamp) = read_back_temporal().await;
    assert_eq!(
        time,
        NaiveTime::from_hms_opt(18, 17, 16).expect("fixture time")
    );
    assert_eq!(
        time.to_jdbc_string(),
        "18:17:16",
        "JDBC 时刻文本必须逐字等于读回值"
    );
    assert_eq!(
        NaiveTime::value_of("18:17:16").expect("合法 JDBC 时刻必须可解析"),
        time,
        "valueOf(String) 必须复现真实读回值"
    );
    assert_eq!(
        NaiveTime::value_of("8:5:3").expect("省略前导零必须可解析"),
        NaiveTime::from_hms_opt(8, 5, 3).expect("loose time"),
        "时、分、秒允许省略前导零"
    );
    match NaiveTime::value_of("18:17") {
        Err(RdbcError::InvalidArgument(message)) => {
            assert_eq!(
                message, "invalid java.sql.Time value: '18:17'",
                "缺秒文本必须保持精确错误"
            );
        }
        other => panic!("缺秒文本必须是 InvalidArgument，实际 {other:?}"),
    }
    assert_eq!(
        NaiveTime::value_of_local_time(time),
        time,
        "valueOf(LocalTime) 必须保持同一时刻"
    );
    assert_eq!(
        NaiveTime::new_time(18, 17, 16).expect("字段构造必须成功"),
        time,
        "字段构造必须复现真实读回时刻"
    );
    assert_eq!(
        NaiveTime::new_time(17, 77, 16).expect("宽松进位必须成功"),
        NaiveTime::from_hms_opt(18, 17, 16).expect("进位结果"),
        "越界分钟必须按宽松日历进位"
    );
    // 毫秒基准取自真实读回的 DATE 与 TIME 组合（同日同时刻），保证
    // new_time_from_millis 的本地时区换算与数据库读回值闭环。
    let base_millis = local_millis(date.and_time(time));
    assert_eq!(
        NaiveTime::new_time_from_millis(base_millis).expect("毫秒构造必须成功"),
        time,
        "真实读回毫秒必须复现真实读回时刻"
    );
}

// ---------------------------------------------------------------------------
// java.sql.Time#toLocalTime()
// ---------------------------------------------------------------------------

/// real_db：`to_local_time` 返回真实 SQLite 读回 TIME 的本地时刻视图。
///
/// 断言：读回值 `18:17:16` 的本地时刻视图与 chrono 基准时刻相等。
/// 对应 Java：`java.sql.Time#toLocalTime`。
#[tokio::test]
async fn sqlite_real_db_batch2_time_local_view() {
    let (_pooled, _date, time, _timestamp) = read_back_temporal().await;
    assert_eq!(
        time.to_local_time(),
        NaiveTime::from_hms_opt(18, 17, 16).expect("fixture time"),
        "本地时刻视图必须保持真实读回值"
    );
}

// ---------------------------------------------------------------------------
// java.sql.Time#getYear / getMonth / getDay / getDate / setYear / setMonth /
// setDate
// ---------------------------------------------------------------------------

/// real_db：`TimeExt` 废弃日期字段族作用于真实 SQLite 读回的 TIME 值。
///
/// JDK 8 语义：`java.sql.Time` 丢弃日期字段，七个访问器/修改器一律抛
/// `IllegalArgumentException`，Rust 侧映射为精确 `InvalidArgument`，且修改器
/// 不得改动真实读回值。
/// 对应 Java：`java.sql.Time#getYear` 等七个废弃方法。
#[tokio::test]
async fn sqlite_real_db_batch2_time_deprecated_fields() {
    let (_pooled, _date, time, _timestamp) = read_back_temporal().await;
    expect_invalid_argument(
        time.get_year().expect_err("getYear 必须按 JDK 8 语义失败"),
        "java.sql.Time#getYear is not supported: java.sql.Time has no date fields",
    );
    expect_invalid_argument(
        time.get_month()
            .expect_err("getMonth 必须按 JDK 8 语义失败"),
        "java.sql.Time#getMonth is not supported: java.sql.Time has no date fields",
    );
    expect_invalid_argument(
        time.get_day().expect_err("getDay 必须按 JDK 8 语义失败"),
        "java.sql.Time#getDay is not supported: java.sql.Time has no date fields",
    );
    expect_invalid_argument(
        time.get_date().expect_err("getDate 必须按 JDK 8 语义失败"),
        "java.sql.Time#getDate is not supported: java.sql.Time has no date fields",
    );
    let mut mutated = time;
    expect_invalid_argument(
        mutated
            .set_year(126)
            .expect_err("setYear 必须按 JDK 8 语义失败"),
        "java.sql.Time#setYear is not supported: java.sql.Time has no date fields",
    );
    expect_invalid_argument(
        mutated
            .set_month(6)
            .expect_err("setMonth 必须按 JDK 8 语义失败"),
        "java.sql.Time#setMonth is not supported: java.sql.Time has no date fields",
    );
    expect_invalid_argument(
        mutated
            .set_date(29)
            .expect_err("setDate 必须按 JDK 8 语义失败"),
        "java.sql.Time#setDate is not supported: java.sql.Time has no date fields",
    );
    assert_eq!(mutated, time, "失败的 set 不得改动真实读回的 TIME 值");
}

// ---------------------------------------------------------------------------
// java.sql.Time#setTime(long) / toInstant()
// ---------------------------------------------------------------------------

/// real_db：`set_time` 与 `to_instant` 作用于真实 SQLite 读回的 TIME 值。
///
/// 断言：`setTime(同日 09:08:07 的本地毫秒)` 真实改写读回时刻；毫秒基准取自
/// 真实读回 TIMESTAMP 派生，保持与数据库读回值闭环；`toInstant` 按 JDK 8 语义
/// 恒定返回不支持（精确 operation）。
/// 对应 Java：`java.sql.Time#setTime`、`java.sql.Time#toInstant`。
#[tokio::test]
async fn sqlite_real_db_batch2_time_set_time() {
    let (_pooled, date, time, _timestamp) = read_back_temporal().await;
    let target = NaiveTime::from_hms_opt(9, 8, 7).expect("fixture time");
    let mut updated = time;
    updated
        .set_time(local_millis(date.and_time(target)))
        .expect("setTime 必须成功");
    assert_eq!(updated, target, "setTime 必须把读回时刻真实改写为 09:08:07");
    match updated.to_instant() {
        Err(RdbcError::UnsupportedOperation { operation }) => {
            assert_eq!(
                operation, "java.sql.Time#toInstant",
                "java.sql.Time#toInstant 必须保持 JDK 8 不支持语义"
            );
        }
        other => panic!("java.sql.Time#toInstant 必须返回 UnsupportedOperation，实际 {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// java.sql.Timestamp#after / before / compareTo(Timestamp) / compareTo(Date) /
// equals(Object) / equals(Timestamp) / hashCode
// ---------------------------------------------------------------------------

/// real_db：`TimestampExt` 比较族方法作用于真实 SQLite 读回的 TIMESTAMP 值。
///
/// 语义边界：载体 `NaiveDateTime` 是从真实 SQLite DATETIME 列读回的
/// `2026-07-29 18:17:16.5`。断言：先毫秒后纳秒的 JDK 8 比较序；`compareTo(Date)`
/// 把毫秒截断视图按 `new Timestamp(getTime())` 补齐纳秒后比较（同值相等、
/// 差 1 毫秒为序）；`equals` 两个入口一致；`hashCode` 只由毫秒决定（相差
/// 1 纳秒散列相同）。
/// 对应 Java：`java.sql.Timestamp#after` 等八个比较方法。
#[tokio::test]
async fn sqlite_real_db_batch2_timestamp_read_back_compare() {
    let (_pooled, _date, _time, timestamp) = read_back_temporal().await;
    assert_eq!(
        timestamp,
        NaiveDateTime::new(
            NaiveDate::from_ymd_opt(2026, 7, 29).expect("fixture date"),
            NaiveTime::from_hms_nano_opt(18, 17, 16, 500_000_000).expect("fixture time"),
        ),
        "真实读回 TIMESTAMP 必须为 2026-07-29 18:17:16.5"
    );
    let later = timestamp + TimeDelta::milliseconds(1);
    let earlier = timestamp - TimeDelta::milliseconds(1);
    assert!(
        !timestamp.after(&timestamp).expect("after 必须可比较"),
        "自身 after 必须为假"
    );
    assert!(
        timestamp.before(&later).expect("before 必须可比较"),
        "读回值必须早于 +1ms 视图"
    );
    assert!(
        later.after(&timestamp).expect("after 必须可比较"),
        "+1ms 视图必须晚于读回值"
    );
    assert_eq!(
        timestamp
            .compare_to(&timestamp)
            .expect("compare_to 必须可比较"),
        std::cmp::Ordering::Equal,
        "自身 compare_to 必须相等"
    );
    assert_eq!(
        timestamp.compare_to(&later).expect("compare_to 必须可比较"),
        std::cmp::Ordering::Less,
        "读回值必须小于 +1ms 视图"
    );
    assert_eq!(
        later.compare_to(&earlier).expect("compare_to 必须可比较"),
        std::cmp::Ordering::Greater,
        "+1ms 视图必须大于 -1ms 视图"
    );
    // compareTo(java.util.Date)：对方只精确到毫秒，同毫秒（纳秒被截断为
    // (millis%1000)*1e6 == 500_000_000）时相等；早 1 毫秒时读回值更大。
    assert_eq!(
        timestamp
            .compare_to_date(&timestamp)
            .expect("compare_to_date 必须可比较"),
        std::cmp::Ordering::Equal,
        "对同毫秒 Date 视图必须相等"
    );
    assert_eq!(
        timestamp
            .compare_to_date(&earlier)
            .expect("compare_to_date 必须可比较"),
        std::cmp::Ordering::Greater,
        "对早 1 毫秒的 Date 视图读回值必须更大"
    );
    assert!(
        timestamp
            .equals_timestamp(&timestamp)
            .expect("equals_timestamp 必须可比较"),
        "自身必须相等"
    );
    assert!(
        !timestamp
            .equals_timestamp(&later)
            .expect("equals_timestamp 必须可比较"),
        "+1ms 视图必须不等"
    );
    assert_eq!(
        timestamp
            .equals_object(&timestamp)
            .expect("equals_object 必须可比较"),
        timestamp
            .equals_timestamp(&timestamp)
            .expect("equals_timestamp 必须可比较"),
        "equals(Object) 对 Timestamp 参数必须与 equals(Timestamp) 一致"
    );
    // hashCode 只由毫秒决定：相差 1 纳秒的两个时间戳散列必须相同。
    let mut plus_nano = timestamp;
    plus_nano
        .set_nanos(500_000_001)
        .expect("1 纳秒偏移必须合法");
    assert_eq!(
        timestamp.hash_code().expect("hash_code 必须可计算"),
        plus_nano.hash_code().expect("hash_code 必须可计算"),
        "hashCode 必须只由毫秒决定"
    );
    assert_ne!(
        timestamp.hash_code().expect("hash_code 必须可计算"),
        later.hash_code().expect("hash_code 必须可计算"),
        "相差 1 毫秒的两个时间戳散列必须不同"
    );
}

// ---------------------------------------------------------------------------
// java.sql.Timestamp#getNanos / setNanos(int)
// ---------------------------------------------------------------------------

/// real_db：`get_nanos`/`set_nanos` 作用于真实 SQLite 读回的 TIMESTAMP 值。
///
/// 断言：读回值秒内纳秒精确为 500000000；`setNanos` 真实替换纳秒字段；
/// 越界（负值与超过 999999999）返回精确 `InvalidArgument` 且不改原值。
/// 对应 Java：`java.sql.Timestamp#getNanos`、`java.sql.Timestamp#setNanos`。
#[tokio::test]
async fn sqlite_real_db_batch2_timestamp_nanos() {
    let (_pooled, _date, _time, timestamp) = read_back_temporal().await;
    assert_eq!(
        timestamp.get_nanos(),
        500_000_000,
        "真实读回值的纳秒字段必须是 500000000"
    );
    let mut adjusted = timestamp;
    adjusted.set_nanos(123_456_789).expect("合法纳秒必须可设置");
    assert_eq!(
        adjusted.get_nanos(),
        123_456_789,
        "setNanos 必须真实替换纳秒字段"
    );
    expect_invalid_argument(
        adjusted
            .set_nanos(-1)
            .expect_err("负纳秒必须按 JDK 8 语义失败"),
        "nanos must be between 0 and 999999999: -1",
    );
    expect_invalid_argument(
        adjusted
            .set_nanos(1_000_000_000)
            .expect_err("超界纳秒必须按 JDK 8 语义失败"),
        "nanos must be between 0 and 999999999: 1000000000",
    );
    assert_eq!(
        adjusted.get_nanos(),
        123_456_789,
        "失败的 setNanos 不得改动当前值"
    );
}

// ---------------------------------------------------------------------------
// java.sql.Timestamp#setTime(long)
// ---------------------------------------------------------------------------

/// real_db：`set_time` 作用于真实 SQLite 读回的 TIMESTAMP 值。
///
/// 断言：`setTime(同日 09:08:07.123 的本地毫秒)` 真实改写读回时间戳为
/// `2026-07-29 09:08:07.123`（毫秒截断后与目标完全一致）。
/// 对应 Java：`java.sql.Timestamp#setTime`。
#[tokio::test]
async fn sqlite_real_db_batch2_timestamp_set_time() {
    let (_pooled, date, _time, timestamp) = read_back_temporal().await;
    let target = date
        .and_hms_nano_opt(9, 8, 7, 123_000_000)
        .expect("合法时刻");
    let mut updated = timestamp;
    updated
        .set_time(local_millis(target))
        .expect("setTime 必须成功");
    assert_eq!(
        updated, target,
        "setTime 必须把读回时间戳真实改写为 2026-07-29 09:08:07.123"
    );
}

// ---------------------------------------------------------------------------
// java.sql.Timestamp#toString / valueOf(String) / valueOf(LocalDateTime) /
// from(Instant) / toLocalDateTime / <init>(int,int,int,int,int,int,int) /
// <init>(long)
// ---------------------------------------------------------------------------

/// real_db：`TimestampExt` 文本与构造族方法作用于真实 SQLite 读回的 TIMESTAMP 值。
///
/// 语义边界：载体是从真实 SQLite DATETIME 列读回的 `2026-07-29 18:17:16.5`。
/// 断言：JDBC 文本按 JDK 8 规则裁掉纳秒尾零（`.5`）；`valueOf(String)` 复现
/// 读回值并拒绝缺时刻文本；毫秒构造（基准取自真实读回值的 `getTime`）与
/// 字段构造（1900/0 基准 + 纳秒）均复现读回值；`from(toInstant)` 往返一致；
/// `toLocalDateTime` 保持本地视图。
/// 对应 Java：`java.sql.Timestamp` 的两个构造器与五个静态/文本方法。
#[tokio::test]
async fn sqlite_real_db_batch2_timestamp_text_and_construction() {
    let (_pooled, _date, _time, timestamp) = read_back_temporal().await;
    assert_eq!(
        timestamp.to_jdbc_string(),
        "2026-07-29 18:17:16.5",
        "纳秒 500000000 必须按 JDK 8 规则输出为 .5"
    );
    assert_eq!(
        NaiveDateTime::value_of("2026-07-29 18:17:16.5").expect("合法 JDBC 时间戳必须可解析"),
        timestamp,
        "valueOf(String) 必须复现真实读回值"
    );
    assert_eq!(
        NaiveDateTime::value_of("2026-07-29 18:17:16").expect("无小数文本必须可解析"),
        NaiveDateTime::new(
            NaiveDate::from_ymd_opt(2026, 7, 29).expect("fixture date"),
            NaiveTime::from_hms_opt(18, 17, 16).expect("fixture time"),
        ),
        "无小数文本必须解析出纳秒为 0 的时间戳"
    );
    match NaiveDateTime::value_of("not-a-timestamp") {
        Err(RdbcError::InvalidArgument(message)) => {
            assert_eq!(
                message, "Timestamp format must be yyyy-mm-dd hh:mm:ss[.fffffffff]",
                "非法文本必须保持精确错误"
            );
        }
        other => panic!("非法文本必须是 InvalidArgument，实际 {other:?}"),
    }
    assert_eq!(
        NaiveDateTime::value_of_local_date_time(timestamp),
        timestamp,
        "valueOf(LocalDateTime) 必须保持同一时间戳"
    );
    assert_eq!(
        timestamp.to_local_date_time(),
        timestamp,
        "toLocalDateTime 必须保持真实读回值"
    );
    let instant = timestamp.to_instant().expect("真实读回值必须可换算瞬时");
    assert_eq!(
        NaiveDateTime::from_instant(instant).expect("from 必须可换算"),
        timestamp,
        "from(toInstant) 必须与真实读回值往返一致"
    );
    assert_eq!(
        NaiveDateTime::new_timestamp(126, 6, 29, 18, 17, 16, 500_000_000)
            .expect("字段构造必须成功"),
        timestamp,
        "1900/0 基准的字段构造必须复现真实读回值"
    );
    // 毫秒基准取自真实读回值自身（毫秒恰为 .5，截断无损失）。
    let base_millis = timestamp
        .get_time()
        .expect("真实读回值的 epoch 毫秒必须可得");
    assert_eq!(
        NaiveDateTime::new_timestamp_from_millis(base_millis).expect("毫秒构造必须成功"),
        timestamp,
        "真实读回毫秒必须复现真实读回时间戳"
    );
}

// ---------------------------------------------------------------------------
// java.sql.Timestamp#toInstant()
// ---------------------------------------------------------------------------

/// real_db：`to_instant` 把真实 SQLite 读回的 TIMESTAMP 换算为瞬时值。
///
/// 断言：瞬时毫秒与 `getTime()`（真实读回值派生）一致，即本地时区换算闭环。
/// 对应 Java：`java.sql.Timestamp#toInstant`。
#[tokio::test]
async fn sqlite_real_db_batch2_timestamp_instant() {
    let (_pooled, _date, _time, timestamp) = read_back_temporal().await;
    let instant = timestamp.to_instant().expect("真实读回值必须可换算瞬时");
    assert_eq!(
        instant.timestamp_millis(),
        timestamp
            .get_time()
            .expect("真实读回值的 epoch 毫秒必须可得"),
        "toInstant 的毫秒必须与 getTime() 一致"
    );
}
