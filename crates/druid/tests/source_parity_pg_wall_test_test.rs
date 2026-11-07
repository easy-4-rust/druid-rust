//! Java `PGWallTest`（Wall PostgreSQL provider 建表检查）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/test/wall/PGWallTest.java
//!
//! Java 用 `PGWallProvider(DEFAULT_CONFIG_DIR)` 检查含 `DOUBLE PRECISION`
//! 列的 CREATE TABLE，断言无违规。Rust 以默认 `WallConfig` 的 PG provider
//! 保留同一可观察契约（默认配置即 provider 出厂配置）。

use druid::sql::{DbType, WallConfig, WallProvider};

/// 对应 Java: com.alibaba.druid.test.wall.PGWallTest#testDoublePrecision
///
/// SQL 逐字符照抄 Java 原文；断言 check 无违规。
#[test]
fn pg_wall_test_test_double_precision() {
    let sql = "CREATE TABLE test_pg_wall (col_int INT NOT NULL, col_double_x DOUBLE PRECISION NOT NULL DEFAULT 0, col_varchar VARCHAR(200) NULL)";
    let provider = WallProvider::new(WallConfig::builder().build());
    provider.set_db_type(DbType::PostgreSql);
    let valid = provider
        .check_valid(sql)
        .expect("Java asserts provider.check returns without violations");
    assert!(valid);
}
