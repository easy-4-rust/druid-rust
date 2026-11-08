//! 来源对齐测试：Java `com.alibaba.druid.bvt.filter.wall.WallStatTest_drop_table`。
//!
//! Java 通过 `provider.getConfig().setDropTableAllow(true)` 在构造后放开 DDL；
//! Rust 的 `WallConfig` 布尔位在构造时固化，等价地在构造前置位同名字段，
//! 断言（checkValid == true 且 dropCount == 1）逐条保留。
//! Java `testPG` 用例未纳入（Rust PG wall 分歧），保留 MISSING。

use druid::sql::{MySqlWallProvider, OracleWallProvider, SqlServerWallProvider, WallConfig};

/// Java 源句，逐字符照抄。
const SQL: &str = "drop table t";

/// 构造等价配置：dropTableAllow=true。
fn java_config() -> WallConfig {
    let mut config = WallConfig::default();
    config.drop_table_allow = true;
    config
}

/// 断言 provider 有效且表 `t` 的 dropCount == 1。
fn assert_drop_count_once(provider: &druid::sql::WallProvider) {
    assert!(provider.check_valid(SQL).unwrap());
    let drop_count = provider
        .table_stat_values(false)
        .into_iter()
        .find(|stat| stat.name == "t")
        .map(|stat| stat.drop_count)
        .unwrap_or_default();
    assert_eq!(drop_count, 1);
}

/// 对应 Java: WallStatTest_drop_table#testMySql。
#[test]
fn wall_stat_test_drop_table_test_mysql() {
    assert_drop_count_once(&MySqlWallProvider::with_config(java_config()));
}

/// 对应 Java: WallStatTest_drop_table#testOracle。
#[test]
fn wall_stat_test_drop_table_test_oracle() {
    assert_drop_count_once(&OracleWallProvider::with_config(java_config()));
}

/// 对应 Java: WallStatTest_drop_table#testSQLServer。
#[test]
fn wall_stat_test_drop_table_test_sql_server() {
    assert_drop_count_once(&SqlServerWallProvider::with_config(java_config()));
}
