//! Wall 方言解析（自 `druid::sql::SqlUtils#dialect` 原样下沉，ADR-CRATE-003 P3.3b）。
//!
//! 唯一实现位于本文件；`druid::sql::SqlUtils::dialect` 保留兼容委托。

use sqlparser::dialect::{
    BigQueryDialect, ClickHouseDialect, Dialect, GenericDialect, HiveDialect, MsSqlDialect,
    MySqlDialect, PostgreSqlDialect, RedshiftSqlDialect, SQLiteDialect, SnowflakeDialect,
};

use super::db_type::DbType;

/// 按数据库方言返回 sqlparser 方言实现。
///
/// 函数体自 `druid::sql::SqlUtils::dialect` 原样搬运；`druid` 侧委托本实现，
/// 保证单一来源。对应 Java：`com.alibaba.druid.sql.SQLUtils` 的方言选择。
#[must_use]
pub fn dialect(db_type: DbType) -> Box<dyn Dialect> {
    match db_type {
        DbType::MySql
        | DbType::MariaDb
        | DbType::OceanBase
        | DbType::Drds
        | DbType::TiDb
        | DbType::GoldenDb
        | DbType::PolarDbX
        | DbType::AdbMySql => Box::new(MySqlDialect {}),
        DbType::PostgreSql
        | DbType::Edb
        | DbType::Greenplum
        | DbType::GaussDb
        | DbType::Hologres => Box::new(PostgreSqlDialect {}),
        DbType::SqlServer | DbType::Jtds | DbType::Synapse => Box::new(MsSqlDialect {}),
        DbType::SQLite => Box::new(SQLiteDialect {}),
        DbType::ClickHouse => Box::new(ClickHouseDialect {}),
        DbType::BigQuery => Box::new(BigQueryDialect {}),
        DbType::Snowflake => Box::new(SnowflakeDialect {}),
        DbType::Redshift => Box::new(RedshiftSqlDialect {}),
        DbType::Hive => Box::new(HiveDialect {}),
        _ => Box::new(GenericDialect {}),
    }
}
