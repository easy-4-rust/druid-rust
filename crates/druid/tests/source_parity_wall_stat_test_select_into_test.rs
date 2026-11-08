//! 来源对齐测试：Java `com.alibaba.druid.bvt.filter.wall.WallStatTest_select_into`。
//!
//! `select * into x from t` 语句：源表 `t` 记 selectCount，目标表不记 selectIntoCount
//! （Java testMySql 显式断言 selectIntoCount == 0）。
//! Java `testPG` 用例未纳入（Rust PG wall 分歧），保留 MISSING。

use druid::sql::{MySqlWallProvider, OracleWallProvider, SqlServerWallProvider};

/// Java 源句，逐字符照抄。
const SQL: &str = "select * into x from t where id = ?";

/// 断言表 `t` 的 selectCount == 1 且 selectIntoCount == 0。
fn assert_select_into_counts(provider: &druid::sql::WallProvider, assert_into_zero: bool) {
    assert!(provider.check_valid(SQL).unwrap());
    let stat = provider
        .table_stat_values(false)
        .into_iter()
        .find(|stat| stat.name == "t");
    let select_count = stat
        .as_ref()
        .map(|value| value.select_count)
        .unwrap_or_default();
    assert_eq!(select_count, 1);
    if assert_into_zero {
        let into_count = stat
            .as_ref()
            .map(|value| value.select_into_count)
            .unwrap_or_default();
        assert_eq!(into_count, 0);
    }
}

/// 对应 Java: WallStatTest_select_into#testMySql —— selectCount==1 且 selectIntoCount==0。
#[test]
fn wall_stat_test_select_into_test_mysql() {
    assert_select_into_counts(&MySqlWallProvider::new(), true);
}

/// 对应 Java: WallStatTest_select_into#testOracle —— selectCount == 1。
#[test]
fn wall_stat_test_select_into_test_oracle() {
    assert_select_into_counts(&OracleWallProvider::new(), false);
}

/// 对应 Java: WallStatTest_select_into#testSQLServer —— selectCount == 1。
#[test]
fn wall_stat_test_select_into_test_sql_server() {
    assert_select_into_counts(&SqlServerWallProvider::new(), false);
}
