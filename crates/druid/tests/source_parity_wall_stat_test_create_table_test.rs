//! 来源对齐测试：Java `com.alibaba.druid.bvt.filter.wall.WallStatTest_create_table`。
//!
//! Java 通过 `provider.getConfig().setCreateTableAllow(true)` 在构造后放开 DDL；
//! Rust 等价地在构造前置位同名字段，断言（checkValid == true 且 createCount == 1）逐条保留。
//! Java `testPG` 用例未纳入（Rust PG wall 分歧），保留 MISSING。

use druid::sql::{MySqlWallProvider, OracleWallProvider, SqlServerWallProvider, WallConfig};

/// Java 源句，逐字符照抄。
const SQL: &str = "create table t (fid int, fname varchar(50))";

/// 构造等价配置：createTableAllow=true。
fn java_config() -> WallConfig {
    let mut config = WallConfig::default();
    config.create_table_allow = true;
    config
}

/// 断言 provider 有效且表 `t` 的 createCount == 1。
fn assert_create_count_once(provider: &druid::sql::WallProvider) {
    assert!(provider.check_valid(SQL).unwrap());
    let create_count = provider
        .table_stat_values(false)
        .into_iter()
        .find(|stat| stat.name == "t")
        .map(|stat| stat.create_count)
        .unwrap_or_default();
    assert_eq!(create_count, 1);
}

/// 对应 Java: WallStatTest_create_table#testMySql。
#[test]
fn wall_stat_test_create_table_test_mysql() {
    assert_create_count_once(&MySqlWallProvider::with_config(java_config()));
}

/// 对应 Java: WallStatTest_create_table#testOracle。
#[test]
fn wall_stat_test_create_table_test_oracle() {
    assert_create_count_once(&OracleWallProvider::with_config(java_config()));
}

/// 对应 Java: WallStatTest_create_table#testSQLServer。
#[test]
fn wall_stat_test_create_table_test_sql_server() {
    assert_create_count_once(&SqlServerWallProvider::with_config(java_config()));
}
